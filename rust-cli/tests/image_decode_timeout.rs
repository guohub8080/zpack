//! 解码的时间上限（进程级的状态，单独一个测试二进制）：解码器碰到截断的输入可能一直转下去——
//! 截断的 JPEG XL 实测 libjxl 不返回，ffmpeg 也不报错。上限到期时这次调用失败、子进程被终止，不留它挂着。
//! 没跑过静态产线的开发机上（库不在）这个测试直接跳过。

#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rust_core::image;
use rust_core::media::ffmpegcli::Tool;
use rust_core::media::toolprocess::ToolRunner;

/// 测试里用的上限：常规的小图是几十毫秒，两秒绰绰有余
const SHORT_LIMIT: Duration = Duration::from_secs(2);

/// 整个用例的墙钟上限：到期就该返回，不能陪解码器一直等
const WALL_CLOCK_LIMIT: Duration = Duration::from_secs(20);

#[test]
fn a_truncated_jxl_is_cut_off_at_the_time_limit() {
    if !Tool::Ffmpeg.available() || !Tool::Ffprobe.available() {
        return;
    }
    image::set_decode_time_limit(SHORT_LIMIT);
    let runner = ToolRunner::new(env!("CARGO_BIN_EXE_zpack"));
    image::set_tool_runner(runner.clone());

    let dir = std::env::temp_dir().join(format!("zpack-image-timeout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let whole: PathBuf = dir.join("whole.jxl");
    let truncated: PathBuf = dir.join("truncated.jxl");
    let output: PathBuf = dir.join("out.png");
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/image-libav/rgb96.png"
    );

    let mut argv: Vec<String> = [
        "-v",
        "error",
        "-nostdin",
        "-y",
        "-i",
        source,
        "-frames:v",
        "1",
        "-c:v",
        "libjxl",
        "-distance",
        "0",
    ]
    .iter()
    .map(|item| item.to_string())
    .collect();
    argv.push(whole.to_str().expect("路径是 UTF-8").to_string());
    let made = runner.run(Tool::Ffmpeg, &argv).expect("起 ffmpeg");
    assert_eq!(made.exit_code, 0, "造 JPEG XL：{}", made.stderr_text());
    let bytes = std::fs::read(&whole).expect("读 JPEG XL");
    std::fs::write(&truncated, &bytes[..bytes.len() * 3 / 10]).expect("写截断的 JPEG XL");

    let started = Instant::now();
    let reason = image::convert(
        truncated.to_str().expect("路径是 UTF-8"),
        output.to_str().expect("路径是 UTF-8"),
        90,
    )
    .expect_err("截断的 JPEG XL 不该解得出来")
    .to_string();
    assert!(
        started.elapsed() < WALL_CLOCK_LIMIT,
        "陪解码器等了 {:?}",
        started.elapsed()
    );
    assert!(
        reason.contains("没有结束") && reason.contains("已终止"),
        "{reason}"
    );
    assert!(!output.exists(), "失败不留半成品");

    // 子进程真的被收掉了：没有哪个 ffmpeg 还攥着这个文件
    let leftovers = std::process::Command::new("pgrep")
        .args(["-f", "truncated.jxl"])
        .output()
        .expect("起 pgrep");
    assert!(
        !leftovers.status.success(),
        "还有子进程没结束：{}",
        String::from_utf8_lossy(&leftovers.stdout)
    );

    let _ = std::fs::remove_dir_all(&dir);
}
