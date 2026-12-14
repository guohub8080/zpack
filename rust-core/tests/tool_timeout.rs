#![cfg(unix)]

//! 工具调用的超时：子进程自己不结束时（解码器碰到截断的输入会一直转下去），到点把它结束掉、报超时。
//! 单独一个测试二进制：`media_cancel.rs` 那边的用例会把进程级的取消标记立起来，放在一起会互相干扰。
//! 不起真的 ffmpeg：子进程换成一个「丢掉第一个参数、执行其余参数」的壳脚本，参数就是普通的 shell 命令。

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rust_core::archive::EngineError;
use rust_core::media::ffmpegcli::Tool;
use rust_core::media::toolprocess::{ToolRunner, tool_error};

/// 壳脚本：引擎起的命令是 `<壳> __ffmpeg <参数…>`——丢掉内部命令，执行其余的
const WRAPPER: &str = "#!/bin/sh\nshift\nexec \"$@\"\n";

/// 等子进程的上限
const LIMIT: Duration = Duration::from_millis(500);

/// 子进程自己的时长：远超上限
const CHILD_LIFETIME_SECS: &str = "30";

/// 用完即删的临时目录，里面放着壳脚本
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("zpack-tool-timeout-{}", std::process::id()));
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sleepers() -> usize {
    let listed = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(format!("sleep {CHILD_LIFETIME_SECS}"))
        .output()
        .expect("跑 pgrep");
    String::from_utf8_lossy(&listed.stdout).lines().count()
}

/// 不结束的子进程：到点被结束掉，报的是超时而不是取消
#[test]
fn timeout_stops_a_tool_that_never_finishes() {
    let scratch = Scratch::new();
    let args = vec![
        "sh".to_string(),
        "-c".to_string(),
        format!("sleep {CHILD_LIFETIME_SECS}"),
    ];
    let started = Instant::now();
    let outcome = scratch
        .runner()
        .run_with_timeout(Tool::Ffmpeg, &args, LIMIT)
        .map(|run| run.stdout_text());
    let reason = outcome.expect_err("超时是失败");
    assert!(reason.contains("没有结束"), "{reason}");
    assert!(reason.contains("已终止"), "{reason}");
    // 500 毫秒的上限：远早于子进程自己的 30 秒
    assert!(started.elapsed() < Duration::from_secs(5), "等太久了");
    // 超时的文案不是取消
    assert_ne!(tool_error(reason.clone()), EngineError::Cancelled);

    // 子进程真的被结束掉了：没有留下还在睡的 sleep
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sleepers(), 0, "子进程没被结束");

    // 不给上限的 run 照旧一直等：正常的子进程该怎样还怎样
    let finished = scratch
        .runner()
        .run(Tool::Ffmpeg, &["sh", "-c", "echo ok"].map(String::from))
        .expect("正常结束");
    assert_eq!(finished.exit_code, 0);
    assert_eq!(finished.stdout_text(), "ok\n");
}
