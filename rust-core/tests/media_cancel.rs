#![cfg(unix)]

//! 媒体引擎的取消：等子进程的时候看着取消标记。信号只发给本进程时（GUI 的「停止」、`kill <pid>`）
//! 子进程收不到，得由引擎结束它——这里验等待与收尾的逻辑。
//!
//! 单独一个测试二进制：取消标记是进程级的全局量，放进 lib 的单测里会和别的用例抢（那些用例默认标记是 false）。
//! 不起真的 ffmpeg：子进程换成一个「丢掉第一个参数、执行其余参数」的壳脚本，参数就是普通的 shell 命令。
//! 真二进制 + 信号的端到端在 `rust-cli/tests/toolprocess.rs`。

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rust_core::archive::EngineError;
use rust_core::archive::cancel;
use rust_core::media::ffmpegcli::Tool;
use rust_core::media::toolprocess::{ToolRunner, tool_error};

/// 壳脚本：引擎起的命令是 `<壳> __ffmpeg <参数…>`——丢掉内部命令，执行其余的
const WRAPPER: &str = "#!/bin/sh\nshift\nexec \"$@\"\n";

/// 让子进程先跑这么久再请求取消（确认它真的起来了）
const RUN_BEFORE_CANCEL: Duration = Duration::from_millis(300);

/// 取消之后允许的收尾时间。子进程自己要跑 [`CHILD_LIFETIME`]，取消了就不该等那么久
const CANCEL_DEADLINE: Duration = Duration::from_secs(3);

/// 子进程自己的时长
const CHILD_LIFETIME: Duration = Duration::from_secs(5);

/// 用完即删的临时目录，里面放着壳脚本
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("zpack-media-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let script = dir.join("tool.sh");
        std::fs::write(&script, WRAPPER).expect("写壳脚本");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("壳脚本给执行位");
        Self(dir)
    }

    fn runner(&self) -> ToolRunner {
        ToolRunner::new(self.0.join("tool.sh"))
    }

    fn path(&self, name: &str) -> String {
        self.0
            .join(name)
            .to_str()
            .expect("临时目录路径是 UTF-8")
            .to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// 在后台请求取消；回传请求那一刻登记着的强制退出目标（子进程在跑就应当登记着）
fn cancel_after(delay: Duration) -> (mpsc::Receiver<u32>, thread::JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        thread::sleep(delay);
        let registered = cancel::kill_on_exit_pid();
        let _ = sender.send(registered);
        cancel::request_cancel();
    });
    (receiver, handle)
}

/// 一次被取消的调用：返回结果、用时、请求取消那一刻登记着的子进程
fn cancelled_call(
    runner: &ToolRunner,
    streaming: bool,
    tool_args: &[&str],
    lines_seen: &mut usize,
) -> (Result<String, String>, Duration, u32) {
    cancel::reset_cancel();
    let started = Instant::now();
    let (registered, canceller) = cancel_after(RUN_BEFORE_CANCEL);
    let outcome = if streaming {
        runner
            .run_streaming(Tool::Ffmpeg, &args(tool_args), &mut |_line| {
                *lines_seen += 1;
            })
            .map(|run| format!("exit={}", run.exit_code))
    } else {
        runner
            .run(Tool::Ffmpeg, &args(tool_args))
            .map(|run| format!("exit={}", run.exit_code))
    };
    let elapsed = started.elapsed();
    let registered = registered.recv().expect("请求取消的线程没跑");
    canceller.join().expect("请求取消的线程 panicked");
    cancel::reset_cancel();
    (outcome, elapsed, registered)
}

/// 取消的四种情形：不流式的等、流式的等、还没起子进程就取消了、没取消时一切照常。
/// 写在一条用例里——取消标记是进程级的，几条用例并行会互相取消
#[test]
fn cancel_ends_the_child_and_reports_it() {
    let scratch = Scratch::new();
    let runner = scratch.runner();
    let mut lines_seen = 0usize;
    let sleep_command = format!("sleep {}", CHILD_LIFETIME.as_secs());

    // 等子进程收齐的那条路（ffprobe、截图这类短调用）
    let (outcome, elapsed, registered) =
        cancelled_call(&runner, false, &["sleep", &sleep_command], &mut lines_seen);
    assert_eq!(outcome.unwrap_err(), cancel::CANCEL_MESSAGE);
    assert!(elapsed < CANCEL_DEADLINE, "取消之后 {elapsed:?} 才返回");
    assert_ne!(registered, 0, "子进程在跑的时候应当登记成强制退出的目标");
    assert_eq!(cancel::kill_on_exit_pid(), 0, "收尾之后登记要撤掉");

    // 边跑边读进度的那条路（转码）
    let (outcome, elapsed, registered) = cancelled_call(
        &runner,
        true,
        &["sh", "-c", "while true; do echo frame=1; sleep 0.2; done"],
        &mut lines_seen,
    );
    assert_eq!(outcome.unwrap_err(), cancel::CANCEL_MESSAGE);
    assert!(elapsed < CANCEL_DEADLINE, "取消之后 {elapsed:?} 才返回");
    assert_ne!(registered, 0);
    assert!(lines_seen > 0, "取消之前读过进度行");
    assert_eq!(cancel::kill_on_exit_pid(), 0);

    // 取消在先：子进程根本不起
    let marker = scratch.path("started");
    cancel::request_cancel();
    let started = Instant::now();
    let outcome = runner.run(
        Tool::Ffmpeg,
        &args(&["sh", "-c", &format!("touch '{}'; sleep 1", marker)]),
    );
    let elapsed = started.elapsed();
    cancel::reset_cancel();
    assert_eq!(outcome.unwrap_err(), cancel::CANCEL_MESSAGE);
    assert!(elapsed < CANCEL_DEADLINE, "{elapsed:?}");
    assert!(
        !std::path::Path::new(&marker).exists(),
        "取消在先还是起了子进程"
    );
    assert_eq!(cancel::kill_on_exit_pid(), 0);

    // 没有取消时一切照常：退出码与 stdout 原样带回来，登记撤掉
    let run = runner
        .run(Tool::Ffmpeg, &args(&["sh", "-c", "echo hi"]))
        .expect("没取消的调用不该失败");
    assert_eq!(run.exit_code, 0);
    assert_eq!(run.stdout_text(), "hi\n");
    assert_eq!(cancel::kill_on_exit_pid(), 0);

    // 工具调用的失败在调用方还原成取消错误，门面据此报「操作已被用户取消」；其余文案照用
    assert_eq!(
        tool_error(cancel::CANCEL_MESSAGE.to_string()),
        EngineError::Cancelled
    );
    assert_eq!(
        tool_error("无法启动内置 ffmpeg".to_string()),
        EngineError::Message("无法启动内置 ffmpeg".to_string())
    );
}
