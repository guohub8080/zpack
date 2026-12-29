//! 输入总量估算与 direct 任务的分流规则（对应 macOS `MyApp.swift` 的 `humanSize` / `totalInputBytes`）。
//!
//! 人类 2026-12-29 定案：direct 任务不自绘进度窗。按输入总大小分流——小的后台静默直跑、什么都不弹；
//! 大的交给桌面版（它自带进度界面）。

use std::path::{Path, PathBuf};

use crate::paths::ENV_SILENT_LIMIT;

/// 算输入总量时最多扫几个文件（目录很深时别拖慢起跑）
const MAX_FILES_SCAN: usize = 2000;

/// 人读大小的单位表
const SIZE_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// 静默直跑的输入总量上限（100 MB）：不超过就在后台直接做完，超过就交给桌面版
pub const SILENT_INPUT_LIMIT_BYTES: u64 = 100 * 1024 * 1024;

/// direct 任务怎么执行
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectRoute {
    /// 后台静默直跑，不弹任何窗口
    Silent,
    /// 交给桌面版对应页面（它自带进度界面）
    DesktopGui,
}

impl DirectRoute {
    /// wire 名（演练输出里的 `route`）
    pub fn as_str(self) -> &'static str {
        match self {
            DirectRoute::Silent => "silent",
            DirectRoute::DesktopGui => "gui",
        }
    }
}

/// 输入总量 `input_bytes` 在上限 `limit_bytes` 之内就静默直跑，否则交给桌面版
pub fn route_for(input_bytes: u64, limit_bytes: u64) -> DirectRoute {
    if input_bytes <= limit_bytes {
        DirectRoute::Silent
    } else {
        DirectRoute::DesktopGui
    }
}

/// 静默直跑的上限：默认 [`SILENT_INPUT_LIMIT_BYTES`]；环境变量 `ZPACK_EXPLORER_SILENT_LIMIT`（字节数）
/// 可覆盖，供门禁脚本把上限调到 1 来验证「超过就交给桌面版」的分流
pub fn silent_limit() -> u64 {
    std::env::var_os(ENV_SILENT_LIMIT)
        .and_then(|raw| raw.to_string_lossy().trim().parse::<u64>().ok())
        .unwrap_or(SILENT_INPUT_LIMIT_BYTES)
}

/// 字节数 → `1.5 GB`（小于 1 KB 显示整数 `512 B`）
pub fn human_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit_idx = 0usize;
    while value >= 1024.0 && unit_idx < SIZE_UNITS.len() - 1 {
        value /= 1024.0;
        unit_idx += 1;
    }
    if unit_idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", SIZE_UNITS[unit_idx])
    }
}

/// 输入总量：目录递归累加（最多扫 `MAX_FILES_SCAN` 个文件）
pub fn input_bytes(paths: &[String]) -> u64 {
    let mut total = 0u64;
    let mut scanned = 0usize;
    for raw_path in paths {
        let path = Path::new(raw_path);
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        if metadata.is_dir() {
            let Ok(entries) = walk(path) else {
                continue;
            };
            for entry in entries {
                scanned += 1;
                if scanned > MAX_FILES_SCAN {
                    return total;
                }
                if let Ok(size) = std::fs::metadata(&entry).map(|metadata| metadata.len()) {
                    total += size;
                }
            }
        } else {
            total += metadata.len();
        }
    }
    total
}

/// 递归列出目录下的全部文件（先序，上限 `MAX_FILES_SCAN` 的两倍，避免深目录卡住）
fn walk(root: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)?;
        for entry in entries.flatten() {
            let path = entry.path();
            // 符号链接不跟：元数据按链接本身算，不展开
            if path.is_dir() && !path.is_symlink() {
                stack.push(path);
            } else {
                out.push(path);
            }
            if out.len() > MAX_FILES_SCAN * 2 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_size_matches_macos_formatting() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(human_size(1024u64.pow(4)), "1.0 TB");
        assert_eq!(human_size(1024u64.pow(5)), "1024.0 TB");
    }

    #[test]
    fn small_inputs_run_silently_and_big_ones_go_to_the_desktop_app() {
        assert_eq!(route_for(0, SILENT_INPUT_LIMIT_BYTES), DirectRoute::Silent);
        assert_eq!(route_for(SILENT_INPUT_LIMIT_BYTES, SILENT_INPUT_LIMIT_BYTES), DirectRoute::Silent, "恰好 100 MB 仍算小");
        assert_eq!(route_for(SILENT_INPUT_LIMIT_BYTES + 1, SILENT_INPUT_LIMIT_BYTES), DirectRoute::DesktopGui);
        assert_eq!(route_for(8_000_000_000, 1), DirectRoute::DesktopGui);
        assert_eq!(DirectRoute::Silent.as_str(), "silent");
        assert_eq!(DirectRoute::DesktopGui.as_str(), "gui");
    }

    #[test]
    fn input_bytes_sums_files_and_directories() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let dir = scratch.path().join("dir");
        std::fs::create_dir_all(dir.join("nested")).expect("建目录");
        std::fs::write(dir.join("nested").join("a.bin"), [0u8; 10]).expect("写文件");
        std::fs::write(dir.join("b.bin"), [0u8; 5]).expect("写文件");
        let file = scratch.path().join("c.bin");
        std::fs::write(&file, [0u8; 7]).expect("写文件");
        let paths = vec![dir.to_string_lossy().into_owned(), file.to_string_lossy().into_owned()];
        assert_eq!(input_bytes(&paths), 22);
        assert_eq!(input_bytes(&["Z:\\definitely\\missing".to_owned()]), 0);
    }
}
