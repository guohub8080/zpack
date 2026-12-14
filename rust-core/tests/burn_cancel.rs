#![cfg(unix)]

//! 做光盘镜像时的取消：写入器每写一块之前看一眼取消标记，半成品镜像随之删除。
//!
//! 单独一个测试二进制：取消标记是进程级的全局量，放进 lib 的单测里会和别的用例抢（那些用例默认
//! 标记是 false）。这台机器上没有光驱，`burn` 的流程在枚举刻录机那一步就停了——所以直接对
//! `master_image` 测；流程本身用假引擎在 rust-core 的单测里走。

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rust_core::archive::cancel;
use rust_core::burn::{Log, master_image};
use rust_core::contract::LogLine;

/// 用来做镜像的文件大小：足够大，写入要一小会儿（不压缩，多大的文件就写多久）
const BIG_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// 镜像文件已经落到盘上这么多字节，才算「真的在写了」
const WRITTEN_BEFORE_CANCEL: u64 = 16 * 1024 * 1024;

/// 等它开始写的上限
const START_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

/// 每次看盘的间隔
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(2);

/// 不收日志的出口
fn silent_log() -> Log {
    Arc::new(|_: &LogLine| {})
}

/// 临时目录里的镜像文件（做镜像时只有一个）
fn image_in(temp_dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(temp_dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "iso"))
}

/// 临时目录里有没有镜像
fn image_exists(temp_dir: &Path) -> bool {
    image_in(temp_dir).is_some()
}

/// 做到一半取消：报的是取消、临时镜像不留
#[test]
fn cancel_midway_stops_mastering_and_removes_the_image() {
    cancel::reset_cancel();
    let scratch = std::env::temp_dir().join(format!("zpack-burn-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let source_dir = scratch.join("source");
    let temp_dir = scratch.join("temp");
    std::fs::create_dir_all(&source_dir).expect("建目录");
    std::fs::create_dir_all(&temp_dir).expect("建目录");
    let big = source_dir.join("big.bin");
    let file = std::fs::File::create(&big).expect("建文件");
    file.set_len(BIG_FILE_BYTES).expect("撑大");
    drop(file);

    let input = big.to_string_lossy().into_owned();
    let temp_text = temp_dir.to_string_lossy().into_owned();
    let worker =
        std::thread::spawn(move || master_image(&[input], "CANCEL", &temp_text, &silent_log()));

    // 镜像文件是先按总长建出来（稀疏）再往里写的：等它真有数据落到盘上再取消
    let started = std::time::Instant::now();
    loop {
        if let Some(image) = image_in(&temp_dir) {
            let on_disk = std::fs::metadata(&image)
                .map(|metadata| metadata.blocks() * 512)
                .unwrap_or(0);
            if on_disk >= WRITTEN_BEFORE_CANCEL {
                break;
            }
        }
        assert!(
            started.elapsed() < START_DEADLINE,
            "等了 {:?} 镜像还没开始写",
            started.elapsed()
        );
        std::thread::sleep(POLL_INTERVAL);
    }
    cancel::request_cancel();

    let failure = worker
        .join()
        .expect("做镜像的线程不该崩")
        .expect_err("取消之后不该做出镜像——做完了的话把这个测试里的大文件再调大些");
    assert_eq!(failure, cancel::CANCEL_MESSAGE);
    assert!(!image_exists(&temp_dir), "半成品镜像要删掉");
    cancel::reset_cancel();

    // 标记复位之后同一个输入照常能做
    let image = master_image(
        &[big.to_string_lossy().into_owned()],
        "CANCEL",
        &temp_dir.to_string_lossy(),
        &silent_log(),
    )
    .expect("复位后做镜像");
    assert_eq!(image.size_bytes() % 2048, 0);
    let path = image.path().to_path_buf();
    drop(image);
    assert!(!path.exists());

    let _ = std::fs::remove_dir_all(&scratch);
}

/// 一开始就已经请求取消：什么都不做，直接报取消
#[test]
fn cancel_requested_beforehand_stops_before_anything() {
    cancel::reset_cancel();
    let scratch =
        std::env::temp_dir().join(format!("zpack-burn-cancel-early-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("建目录");

    cancel::request_cancel();
    let failure = master_image(
        &[scratch.to_string_lossy().into_owned()],
        "EARLY",
        &scratch.to_string_lossy(),
        &silent_log(),
    )
    .expect_err("已请求取消");
    assert_eq!(failure, cancel::CANCEL_MESSAGE);
    assert!(!image_exists(&scratch));
    cancel::reset_cancel();

    let _ = std::fs::remove_dir_all(&scratch);
}
