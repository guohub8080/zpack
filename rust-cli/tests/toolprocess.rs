//! 媒体引擎给 ffmpeg / ffprobe 起子进程的端到端：子进程 = 真的 zpack 二进制 + 内部命令，
//! 子进程里进程内直调官方 main。没跑过 mac 静态产线的开发机上（库不在）这些测试直接跳过。
//!
//! 用真二进制而不是在测试进程里直接调：官方 CLI 的 main 一个进程只能跑一次（见
//! `rust_core::media::ffmpegcli` 的头注），这里的用例恰恰要验「连着调很多次互不串状态」。

use rust_core::media::ffmpegcli::Tool;
use rust_core::media::toolprocess::ToolRunner;

/// 用例自己造的一个 16×16、5 帧/秒、0.2 秒的测试片
const CLIP_SOURCE: &str = "testsrc=duration=0.2:size=16x16:rate=5";

fn runner() -> ToolRunner {
    ToolRunner::new(env!("CARGO_BIN_EXE_zpack"))
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// 造一个用完即删的临时目录
struct ScratchDir(std::path::PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("zpack-toolprocess-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    fn clip(&self, name: &str) -> String {
        self.0
            .join(name)
            .to_str()
            .expect("临时目录路径是 UTF-8")
            .to_string()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 引擎里转码用的参数：不读键盘、不出横幅
fn transcode_args(clip: &str) -> Vec<String> {
    args(&[
        "-nostdin",
        "-hide_banner",
        "-f",
        "lavfi",
        "-i",
        CLIP_SOURCE,
        "-pix_fmt",
        "yuv420p",
        "-y",
        clip,
    ])
}

#[test]
fn every_child_reports_its_own_tool() {
    if !Tool::Ffprobe.available() {
        eprintln!("跳过：本平台没有接 ffmpeg 静态产线");
        return;
    }
    let runner = runner();
    let ffprobe = runner
        .run(Tool::Ffprobe, &args(&["-version"]))
        .expect("起子进程");
    assert_eq!(ffprobe.exit_code, 0);
    let banner = ffprobe.stdout_text();
    assert!(banner.starts_with("ffprobe version "), "{banner}");
    // 出生年份是 fftools 里写死的常量（ffmpeg 2000 / ffprobe 2007）：对得上说明每工具全局量绑的是自己那份
    assert!(banner.contains("Copyright (c) 2007-"), "{banner}");
    assert!(
        !ffprobe.stderr_text().contains("开始执行"),
        "内部命令不打开始日志: {}",
        ffprobe.stderr_text()
    );

    let ffmpeg = runner
        .run(Tool::Ffmpeg, &args(&["-version"]))
        .expect("起子进程");
    assert_eq!(ffmpeg.exit_code, 0);
    let banner = ffmpeg.stdout_text();
    assert!(banner.starts_with("ffmpeg version "), "{banner}");
    assert!(banner.contains("Copyright (c) 2000-"), "{banner}");
    assert!(banner.contains("--enable-libx264"), "{banner}");
    assert!(banner.contains("--enable-videotoolbox"), "{banner}");

    // 再来一轮：每个子进程都是新的，谁也不带谁的状态
    let again = runner
        .run(Tool::Ffprobe, &args(&["-version"]))
        .expect("起子进程");
    assert!(
        again.stdout_text().starts_with("ffprobe version "),
        "{}",
        again.stdout_text()
    );
}

#[test]
fn help_goes_to_the_tool_not_to_zpack() {
    if !Tool::Ffprobe.available() {
        eprintln!("跳过：本平台没有接 ffmpeg 静态产线");
        return;
    }
    let runner = runner();
    let ffprobe_help = runner.run(Tool::Ffprobe, &args(&["-h"])).expect("起子进程");
    assert_eq!(ffprobe_help.exit_code, 0);
    assert!(
        ffprobe_help
            .stdout_text()
            .contains("usage: ffprobe [OPTIONS]"),
        "{}",
        &ffprobe_help
            .stdout_text()
            .chars()
            .take(600)
            .collect::<String>()
    );
    let ffmpeg_help = runner.run(Tool::Ffmpeg, &args(&["-h"])).expect("起子进程");
    assert_eq!(ffmpeg_help.exit_code, 0);
    assert!(
        ffmpeg_help
            .stdout_text()
            .contains("usage: ffmpeg [options]"),
        "{}",
        &ffmpeg_help
            .stdout_text()
            .chars()
            .take(600)
            .collect::<String>()
    );
}

#[test]
fn exit_code_and_stderr_pass_through() {
    if !Tool::Ffmpeg.available() {
        eprintln!("跳过：本平台没有接 ffmpeg 静态产线");
        return;
    }
    let runner = runner();
    // 缺参数：ffmpeg 报用法、退出码 1——不是 zpack 的用法 JSON
    let no_args = runner.run(Tool::Ffmpeg, &args(&[])).expect("起子进程");
    assert_eq!(no_args.exit_code, 1);
    let whole = format!("{}{}", no_args.stdout_text(), no_args.stderr_text());
    assert!(whole.contains("usage: ffmpeg [options]"), "{whole}");
    assert!(!whole.contains("\"is_success\""), "{whole}");

    // 输入不存在：失败信息在 stderr，退出码非 0
    let missing = runner
        .run(
            Tool::Ffmpeg,
            &args(&[
                "-hide_banner",
                "-nostdin",
                "-i",
                "/nonexistent/zpack-probe.mp4",
            ]),
        )
        .expect("起子进程");
    assert_ne!(missing.exit_code, 0);
    assert!(
        missing.stderr_text().contains("No such file or directory"),
        "{}",
        missing.stderr_text()
    );
}

#[test]
fn transcodes_and_probes_repeat_without_carrying_state() {
    if !Tool::Ffmpeg.available() || !Tool::Ffprobe.available() {
        eprintln!("跳过：本平台没有接 ffmpeg 静态产线");
        return;
    }
    let runner = runner();
    let scratch = ScratchDir::new("repeat");
    for round in 0..2 {
        let clip = scratch.clip(&format!("clip-{round}.mp4"));
        let transcode = runner
            .run(Tool::Ffmpeg, &transcode_args(&clip))
            .expect("起子进程");
        assert_eq!(transcode.exit_code, 0, "{}", transcode.stderr_text());
        assert!(
            transcode.stdout.is_empty(),
            "日志跑到 stdout 上去了: {}",
            transcode.stdout_text()
        );
        assert!(
            transcode.stderr_text().contains("video:"),
            "{}",
            transcode.stderr_text()
        );

        let format_only = runner
            .run(
                Tool::Ffprobe,
                &args(&[
                    "-v",
                    "error",
                    "-show_entries",
                    "format=duration",
                    "-of",
                    "json",
                    &clip,
                ]),
            )
            .expect("起子进程");
        assert_eq!(format_only.exit_code, 0, "{}", format_only.stderr_text());
        let format_report = format_only.stdout_text();
        assert!(format_report.contains("\"format\""), "{format_report}");
        assert!(!format_report.contains("\"streams\""), "{format_report}");

        // 紧接着只要流信息：不能带上上一次的 format（同一个进程里连调两次会带——这正是要隔离开的原因）
        let streams_only = runner
            .run(
                Tool::Ffprobe,
                &args(&[
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_name,width,height",
                    "-of",
                    "json",
                    &clip,
                ]),
            )
            .expect("起子进程");
        assert_eq!(streams_only.exit_code, 0, "{}", streams_only.stderr_text());
        let stream_report = streams_only.stdout_text();
        assert!(
            stream_report.contains("\"codec_name\": \"h264\""),
            "{stream_report}"
        );
        assert!(stream_report.contains("\"width\": 16"), "{stream_report}");
        assert!(stream_report.contains("\"height\": 16"), "{stream_report}");
        assert!(!stream_report.contains("\"format\""), "{stream_report}");
    }
}

/// 目录里的 `.zpack-` 临时文件（引擎写到一半的产物）
fn temp_files(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.starts_with(".zpack-"))
                .collect()
        })
        .unwrap_or_default()
}

/// 用户取消：只给 CLI 进程发 SIGTERM（GUI 的「停止」就是这样发的），引擎要结束正在跑的子进程、
/// 清掉半成品、如实报取消。源是 320×240、3000 帧的测试片——不到 1MB，转成 av1 要编好几秒
#[cfg(unix)]
#[test]
fn cancel_signal_stops_the_encode_and_cleans_up() {
    if !Tool::Ffmpeg.available() {
        eprintln!("跳过：本平台没有接 ffmpeg 静态产线");
        return;
    }
    let runner = runner();
    let scratch = ScratchDir::new("cancel");
    let source = scratch.clip("long.mp4");
    let make = runner
        .run(
            Tool::Ffmpeg,
            &args(&[
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=120:size=320x240:rate=25",
                "-pix_fmt",
                "yuv420p",
                "-y",
                &source,
            ]),
        )
        .expect("起子进程");
    assert_eq!(make.exit_code, 0, "{}", make.stderr_text());

    let output = scratch.clip("out.mp4");
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_zpack"));
    command
        .args(["media", "convert", &source, &output, "--codec", "av1"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().expect("起 zpack");

    // 等它真的开始编：输出旁边出现临时文件
    let started = std::time::Instant::now();
    while temp_files(&scratch.0).is_empty() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "编码一直没开始"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // SAFETY: 给自己起的子进程发信号
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }

    // 不到编码跑完就该退出
    let deadline = std::time::Duration::from_secs(10);
    let mut exited = false;
    while started.elapsed() < deadline {
        if child.try_wait().expect("等 zpack 退出").is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
        panic!("SIGTERM 之后还在编：取消没生效");
    }
    let finished = child.wait_with_output().expect("收 zpack 的输出");
    assert_eq!(finished.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&finished.stdout),
        "{\"is_success\":false,\"error_info\":\"操作已被用户取消\"}\n"
    );
    assert!(
        !scratch.0.join("out.mp4").exists(),
        "取消之后不该有正式产物"
    );
    assert!(
        temp_files(&scratch.0).is_empty(),
        "半成品没清: {:?}",
        temp_files(&scratch.0)
    );
}
