//! 分卷创建：完整归档写完后按固定大小做字节切分（`.001/.002/...`，`cat` 即还原）——
//! 格式无关的纯字节切分，业界主流压缩器同款。`core/core.go` 的 `splitArchiveIntoVolumes` 的移植。

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use super::Logger;
use super::common::report_log;
use crate::contract::gopath;

/// 分卷大小下限：64KB=65536 字节（业界主流压缩器同值）
pub const VOLUME_SIZE_MINIMUM: i64 = 65536;

/// 分卷拷贝缓冲上限（1MB；卷比它小时按卷大小）
const SPLIT_BUFFER_MAXIMUM: i64 = 1 << 20;

/// 校验分卷大小：低于下限即报错（文案即对外 `error_info`）。
/// 比 Go 早一步——Go 是整档写完才查下限再删掉，这里在动工前就拦住
pub fn validate_volume_size(volume_size: i64) -> Result<(), String> {
    if volume_size < VOLUME_SIZE_MINIMUM {
        Err(format!(
            "分卷大小不得小于 {VOLUME_SIZE_MINIMUM} 字节（64KB），收到: {volume_size}"
        ))
    } else {
        Ok(())
    }
}

/// 字节切分：完整归档 → `.001/.002/...`；返回首卷路径与全卷总字节。
/// 整档不超过单卷大小：不切分，保持原文件名（不产孤零零的 `.001`）；此时已有旧分卷的话
/// 提示一句（不动它们）。
///
/// 比 Go 多做对的一条：上一轮分卷留下的更高序号的卷会被清掉——新一轮只写出 `.001`–`.003`，
/// 旧的 `.004` 还在的话，`extract xxx.001` 会把五段拼在一起解出坏数据
/// （Go 原样留着，这是个数据完整性漏洞）。失败时本次已写卷段全部清理（原归档由调用方删）
pub fn split_archive_into_volumes(
    archive_path: &str,
    volume_size: i64,
    log: Logger,
) -> Result<(String, i64), String> {
    let open_failed = |io_err: std::io::Error| gopath::go_path_error("open", archive_path, &io_err);
    let mut archive_file = File::open(archive_path).map_err(open_failed)?;
    let archive_size = archive_file.metadata().map_err(open_failed)?.len();

    if archive_size <= volume_size as u64 {
        report_log(
            &log,
            format!("归档 {archive_size} 字节未超过单卷大小 {volume_size} 字节，不分卷"),
        );
        if std::path::Path::new(&volume_path(archive_path, 1)).exists() {
            report_log(
                &log,
                format!("已有旧分卷未被改动: {}", volume_path(archive_path, 1)),
            );
        }
        return Ok((archive_path.to_string(), archive_size as i64));
    }

    let mut buffer = vec![0u8; volume_size.min(SPLIT_BUFFER_MAXIMUM) as usize];
    let mut remaining = archive_size as i64;
    let mut total_bytes = 0i64;
    let mut volume_idx = 1usize;
    let mut written_volumes: Vec<String> = Vec::new();
    while remaining > 0 {
        let volume_path = volume_path(archive_path, volume_idx);
        let volume_bytes = match write_one_volume(
            &mut archive_file,
            archive_path,
            &volume_path,
            volume_size,
            &mut remaining,
            &mut buffer,
        ) {
            Ok(volume_bytes) => volume_bytes,
            Err(split_err) => {
                remove_volumes(&written_volumes);
                return Err(split_err);
            }
        };
        written_volumes.push(volume_path.clone());
        total_bytes += volume_bytes;
        report_log(&log, format!("分卷 {volume_path}: {volume_bytes} 字节"));
        volume_idx += 1;
    }

    // 清掉上一轮留下的更高序号的卷：拼接解压会把它们接在本次的卷后面
    let mut stale_idx = volume_idx;
    loop {
        let stale_path = volume_path(archive_path, stale_idx);
        match std::fs::remove_file(&stale_path) {
            Ok(()) => report_log(&log, format!("清理旧分卷: {stale_path}")),
            Err(remove_err) if remove_err.kind() == std::io::ErrorKind::NotFound => break,
            Err(remove_err) => {
                remove_volumes(&written_volumes);
                return Err(gopath::go_path_error("remove", &stale_path, &remove_err));
            }
        }
        stale_idx += 1;
    }

    // 全卷写好、句柄已关才删原归档（Windows 不允许删除被占用的文件）
    drop(archive_file);
    if let Err(remove_err) = std::fs::remove_file(archive_path) {
        remove_volumes(&written_volumes);
        return Err(gopath::go_path_error("remove", archive_path, &remove_err));
    }
    // remaining > 0 进循环、读到 EOF 才出：至少写过一卷
    match written_volumes.first() {
        Some(first_volume) => Ok((first_volume.clone(), total_bytes)),
        None => Err("归档为空，无法分卷".to_string()),
    }
}

/// 第 `volume_idx` 卷的路径（序号至少三位，`out.zip.001`）
fn volume_path(archive_path: &str, volume_idx: usize) -> String {
    format!("{archive_path}.{volume_idx:03}")
}

/// 写出一卷：从归档读至多 `volume_size` 字节。返回本卷字节数；`remaining` 就地扣减
fn write_one_volume(
    archive_file: &mut File,
    archive_path: &str,
    volume_path: &str,
    volume_size: i64,
    remaining: &mut i64,
    buffer: &mut [u8],
) -> Result<i64, String> {
    let mut volume_file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(volume_path)
        .map_err(|io_err| gopath::go_path_error("open", volume_path, &io_err))?;
    let mut volume_bytes = 0i64;
    while volume_bytes < volume_size && *remaining > 0 {
        let chunk_len = (buffer.len() as i64)
            .min(*remaining)
            .min(volume_size - volume_bytes) as usize;
        let read_len = archive_file
            .read(&mut buffer[..chunk_len])
            .map_err(|io_err| gopath::go_path_error("read", archive_path, &io_err))?;
        // 提前读到 EOF（归档在切分途中被截短）：删掉半成品并报错，绝不返回 Ok(0) 触发外层死循环
        if read_len == 0 {
            drop(volume_file);
            let _ = std::fs::remove_file(volume_path);
            return Err(format!("归档在分卷期间被改动（变短了）: {archive_path}"));
        }
        volume_file
            .write_all(&buffer[..read_len])
            .map_err(|io_err| gopath::go_path_error("write", volume_path, &io_err))?;
        volume_bytes += read_len as i64;
        *remaining -= read_len as i64;
    }
    Ok(volume_bytes)
}

/// 失败路径清理已写卷段
fn remove_volumes(volume_paths: &[String]) {
    for volume_path in volume_paths {
        let _ = std::fs::remove_file(volume_path);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("zpack-volumes-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn volume_paths(archive_path: &str) -> Vec<std::path::PathBuf> {
        let mut paths: Vec<_> =
            std::fs::read_dir(std::path::Path::new(archive_path).parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.to_string_lossy().starts_with(archive_path))
                .collect();
        paths.sort();
        paths
    }

    /// 下限校验的文案
    #[test]
    fn minimum_size_text() {
        assert_eq!(
            validate_volume_size(100).unwrap_err(),
            "分卷大小不得小于 65536 字节（64KB），收到: 100"
        );
        assert!(validate_volume_size(65536).is_ok());
    }

    fn collecting_log() -> (crate::archive::Logger, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink_lines = Arc::clone(&lines);
        let sink: crate::archive::LogSink = Arc::new(move |line: &crate::contract::LogLine| {
            sink_lines.lock().unwrap().push(line.message.clone());
        });
        (Some(sink), lines)
    }

    /// 超过单卷大小 → 等分 + 尾卷，cat 还原；不超过 → 不切分
    #[test]
    fn split_and_no_split() {
        let scratch = Scratch::new();
        let archive_path = scratch.path("out.zip");
        let payload: Vec<u8> = (0..200_000u32)
            .map(|value| value.wrapping_mul(2_654_435_761) as u8)
            .collect();
        std::fs::write(&archive_path, &payload).unwrap();

        let (first_volume, total_bytes) =
            split_archive_into_volumes(&archive_path, 65_536, None).unwrap();
        assert_eq!(first_volume, format!("{archive_path}.001"));
        assert_eq!(total_bytes, 200_000);
        assert!(!std::path::Path::new(&archive_path).exists());
        let paths = volume_paths(&archive_path);
        let names: Vec<String> = paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["out.zip.001", "out.zip.002", "out.zip.003", "out.zip.004"]
        );
        let mut merged = Vec::new();
        for path in &paths {
            merged.extend(std::fs::read(path).unwrap());
        }
        assert_eq!(merged, payload);

        // 再分一次、这次只出两卷：上一轮的 .003 / .004 必须被清掉
        std::fs::write(&archive_path, &payload[..100_000]).unwrap();
        let (log, lines) = collecting_log();
        let (first_volume, total_bytes) =
            split_archive_into_volumes(&archive_path, 65_536, log).unwrap();
        assert_eq!(
            (first_volume.as_str(), total_bytes),
            (format!("{archive_path}.001").as_str(), 100_000)
        );
        let names: Vec<String> = volume_paths(&archive_path)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["out.zip.001", "out.zip.002"]);
        let logged = lines.lock().unwrap().clone();
        assert!(
            logged.contains(&format!("分卷 {archive_path}.001: 65536 字节")),
            "{logged:?}"
        );
        assert!(
            logged.contains(&format!("清理旧分卷: {archive_path}.003")),
            "{logged:?}"
        );
        assert!(
            logged.contains(&format!("清理旧分卷: {archive_path}.004")),
            "{logged:?}"
        );

        // 不超过单卷大小：保持原名，没有新 .001；旧分卷提示一句、不动
        std::fs::write(&archive_path, b"small").unwrap();
        let (log, lines) = collecting_log();
        let (archive, size_bytes) = split_archive_into_volumes(&archive_path, 65_536, log).unwrap();
        assert_eq!((archive.as_str(), size_bytes), (archive_path.as_str(), 5));
        assert!(
            volume_paths(&archive_path)
                .iter()
                .any(|path| path.ends_with("out.zip.001"))
        );
        let logged = lines.lock().unwrap().clone();
        assert!(
            logged.contains(&"归档 5 字节未超过单卷大小 65536 字节，不分卷".to_string()),
            "{logged:?}"
        );
        assert!(
            logged.contains(&format!("已有旧分卷未被改动: {archive_path}.001")),
            "{logged:?}"
        );
    }

    /// 回归：分卷途中若原归档被截短导致提前 EOF，必须立即报错并清理半成品卷，绝不陷入死循环
    #[test]
    fn write_one_volume_errors_on_unexpected_eof() {
        let scratch = Scratch::new();
        let archive_path = scratch.path("shrunk.zip");
        let volume_out = scratch.path("shrunk.zip.001");
        std::fs::write(&archive_path, b"short-data").unwrap();

        let mut archive_file = File::open(&archive_path).unwrap();
        let mut remaining = 100_000i64;
        let mut buffer = vec![0u8; 4096];
        let failure = write_one_volume(
            &mut archive_file,
            &archive_path,
            &volume_out,
            65_536,
            &mut remaining,
            &mut buffer,
        )
        .unwrap_err();
        assert!(
            failure.starts_with("归档在分卷期间被改动（变短了）: "),
            "{failure}"
        );
        assert!(
            !std::path::Path::new(&volume_out).exists(),
            "提前 EOF 时半成品卷必须被清理"
        );
    }
}
