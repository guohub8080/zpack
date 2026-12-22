//! `zpack bench` 的端到端：真二进制把缺省基准行跑一遍，自己刚写出的归档自己必须解得开。
//!
//! 回归 archive-001 的两处 P0：`zip --level 1` 压随机大文件产出损坏流（stderr 里出现
//! 「解压失败」）；`tar.gz` 单流写满约 2.4MB 后因输出缓冲逐次翻倍去申请 64GiB，进程直接
//! abort、连 JSON 都没有。语料取 6MB，单流 tar.gz 越过那条崩溃线。

use std::process::Command;

/// 语料大小（MB）：归档要过 2.4MB，单流 tar.gz 才会走到曾经崩溃的那一步
const SIZE_MB: i64 = 6;

/// 缺省基准行里与平台无关的几行（7z 行要官方静态库，没跑过产线的机器上没有）
const ALWAYS_PRESENT_ROWS: [&str; 7] = [
    "zip",
    "tar.gz",
    "tar.gz 并行",
    "tar",
    "tar.zst",
    "tar.zst 并行",
    "tar.xz",
];

#[test]
fn bench_round_trips_every_row() {
    let scratch = std::env::temp_dir().join(format!("zpack-bench-clean-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("建临时目录");
    let output = Command::new(env!("CARGO_BIN_EXE_zpack"))
        .args([
            "bench",
            "--size",
            &SIZE_MB.to_string(),
            "--temp-dir",
            scratch.to_str().expect("临时目录路径是 UTF-8"),
        ])
        .output()
        .expect("起 zpack 进程");
    let _ = std::fs::remove_dir_all(&scratch);

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "bench 退出码不是 0（{:?}）\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    assert!(
        stdout.starts_with("{\"is_success\":true,\"data\":{"),
        "stdout 不是成功信封: {stdout}"
    );
    for row_name in ALWAYS_PRESENT_ROWS {
        assert!(
            stdout.contains(&format!("{{\"format\":\"{row_name}\",")),
            "缺 {row_name} 这一行: {stdout}"
        );
    }
    assert!(
        !stderr.contains("解压失败") && !stderr.contains("压缩失败"),
        "自己写出的归档自己解不开:\n{stderr}"
    );
    assert!(
        stdout.contains(&format!("\"data_size_mb\":{SIZE_MB},")),
        "{stdout}"
    );
}
