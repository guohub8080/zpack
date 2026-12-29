//! 任务结果 → 人类可读摘要，对应 macOS `MyApp.swift` 的 `buildResultSummary` / `humanSize` / `totalInputBytes`。
//!
//! 引擎的 stdout 信封 `data` 形状因命令而异，这里只挑摘要要用的几个字段，缺了就略过那一行。

use std::path::Path;

use serde_json::Value;

/// 摘要里最多列几个哈希条目
const MAX_HASH_LINES: usize = 3;

/// 算输入总量时最多扫几个文件（目录很深时别拖慢起跑）
const MAX_FILES_SCAN: usize = 2000;

/// 人读大小的单位表
const SIZE_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// 进度窗 / 结果窗上的一段文字
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultSummary {
    pub title: String,
    pub body: String,
    /// 完成后「打开文件夹」要定位的产物；失败或哈希类为 `None`
    pub reveal_path: Option<String>,
}

/// 字节数 → `1.5 GB`（小于 1 KB 显示整数 `512 B`），与 macOS 一致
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
fn walk(root: &Path) -> Result<Vec<std::path::PathBuf>, std::io::Error> {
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

/// 把一次执行的结果变成窗口上的标题与正文
pub fn build_result_summary(
    success: bool,
    action_title: &str,
    command_head: &str,
    data: Option<&Value>,
    error_info: Option<&str>,
    fallback_path: Option<&str>,
) -> ResultSummary {
    if !success {
        let reason = error_info.unwrap_or("命令执行失败，可点击左下角「在 zpack 中打开…」进一步处理。");
        return ResultSummary {
            title: format!("zpack ❌ {action_title}失败"),
            body: reason.to_owned(),
            reveal_path: None,
        };
    }
    let payload = data.unwrap_or(&Value::Null);

    // 哈希单文件 / 批量 / 清单核对摘要
    if command_head == "hash" {
        if let (Some(passed), Some(failed)) = (
            payload.get("passed").and_then(Value::as_u64),
            payload.get("failed").and_then(Value::as_u64),
        ) {
            return ResultSummary {
                title: "zpack ✅ 校验完成".to_owned(),
                body: format!("通过 {passed} 项 · 失败 {failed} 项"),
                reveal_path: None,
            };
        }
        if let Some(digest) = payload.get("hash").and_then(Value::as_str) {
            let algorithm = payload
                .get("algorithm")
                .and_then(Value::as_str)
                .unwrap_or("SHA-256")
                .to_uppercase();
            return ResultSummary {
                title: format!("zpack ✅ {algorithm}"),
                body: digest.to_owned(),
                reveal_path: None,
            };
        }
        if let Some(files) = payload.get("files").and_then(Value::as_array).filter(|files| !files.is_empty()) {
            let lines: Vec<String> = files
                .iter()
                .take(MAX_HASH_LINES)
                .filter_map(|item| {
                    let digest = item.get("hash").and_then(Value::as_str)?;
                    let name = item
                        .get("file")
                        .and_then(Value::as_str)
                        .and_then(|file| Path::new(file).file_name().map(|name| name.to_string_lossy().into_owned()))
                        .unwrap_or_default();
                    Some(format!("{name}\n{digest}"))
                })
                .collect();
            let suffix = if files.len() > MAX_HASH_LINES {
                format!("\n…等共 {} 个文件", files.len())
            } else {
                String::new()
            };
            return ResultSummary {
                title: "zpack ✅ 哈希计算完成".to_owned(),
                body: format!("{}{suffix}", lines.join("\n")),
                reveal_path: None,
            };
        }
    }

    let product_path = ["archive", "output", "output_dir"]
        .iter()
        .filter_map(|key| payload.get(key).and_then(Value::as_str))
        .next()
        .or(fallback_path);
    let name = product_path
        .and_then(|product| Path::new(product).file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let location = product_path
        .and_then(|product| Path::new(product).parent().map(|parent| parent.to_string_lossy().into_owned()))
        .filter(|parent| !parent.is_empty())
        .unwrap_or_default();

    let mut metrics: Vec<String> = Vec::new();
    if let Some(count) = payload.get("file_count").and_then(Value::as_u64) {
        metrics.push(format!("{count} 个文件"));
    }
    if let Some(images) = payload.get("image_count").and_then(Value::as_u64) {
        metrics.push(format!("{images} 张图片"));
    }
    if let Some(pages) = payload.get("page_count").and_then(Value::as_u64) {
        metrics.push(format!("{pages} 页"));
    }
    if let Some(tested) = payload.get("tested_entries").and_then(Value::as_u64) {
        metrics.push(format!("{tested} 个条目完好"));
    }
    let bytes = ["output_bytes", "size_bytes"]
        .iter()
        .filter_map(|key| payload.get(key).and_then(Value::as_u64))
        .next()
        .unwrap_or(0);
    if bytes > 0 {
        metrics.push(human_size(bytes));
    }
    if let Some(skipped) = payload.get("skipped").and_then(Value::as_u64).filter(|skipped| *skipped > 0) {
        metrics.push(format!("跳过已存在 {skipped}"));
    }

    let mut lines: Vec<String> = Vec::new();
    if !name.is_empty() {
        lines.push(name);
    }
    if !metrics.is_empty() {
        lines.push(metrics.join(" · "));
    }
    if !location.is_empty() {
        lines.push(format!("位置：{location}"));
    }
    ResultSummary {
        title: format!("zpack ✅ {action_title}完成"),
        body: if lines.is_empty() { "已完成".to_owned() } else { lines.join("\n") },
        reveal_path: product_path.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn human_size_matches_macos_formatting() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(human_size(1024u64.pow(4)), "1.0 TB");
        assert_eq!(human_size(1024u64.pow(5)), "1024.0 TB");
    }

    #[test]
    fn failure_uses_error_info_or_the_default_hint() {
        let summary = build_result_summary(false, "解压归档", "extract", None, Some("需要密码"), Some("/work/demo.zip"));
        assert_eq!(summary.title, "zpack ❌ 解压归档失败");
        assert_eq!(summary.body, "需要密码");
        assert_eq!(summary.reveal_path, None);
        let default = build_result_summary(false, "解压归档", "extract", None, None, None);
        assert!(default.body.contains("在 zpack 中打开"));
    }

    #[test]
    fn hash_summaries_cover_manifest_digest_and_batch() {
        let manifest = json!({"passed": 4, "failed": 1});
        let summary = build_result_summary(true, "核对校验清单", "hash", Some(&manifest), None, None);
        assert_eq!((summary.title.as_str(), summary.body.as_str()), ("zpack ✅ 校验完成", "通过 4 项 · 失败 1 项"));

        let digest = json!({"hash": "abc123", "algorithm": "sha256"});
        let summary = build_result_summary(true, "文件哈希", "hash", Some(&digest), None, None);
        assert_eq!(summary.title, "zpack ✅ SHA256");

        let files = json!({"files": [
            {"file": "/work/a.txt", "hash": "h1"}, {"file": "/work/b.txt", "hash": "h2"},
            {"file": "/work/c.txt", "hash": "h3"}, {"file": "/work/d.txt", "hash": "h4"}
        ]});
        let summary = build_result_summary(true, "文件哈希", "hash", Some(&files), None, None);
        assert_eq!(summary.title, "zpack ✅ 哈希计算完成");
        assert_eq!(summary.body, "a.txt\nh1\nb.txt\nh2\nc.txt\nh3\n…等共 4 个文件");
    }

    #[test]
    fn archive_summary_lists_name_metrics_and_location() {
        let data = json!({"output": "/work/photos.zip", "file_count": 3, "output_bytes": 1536});
        let summary = build_result_summary(true, "压缩为 ZIP", "compress", Some(&data), None, None);
        assert_eq!(summary.title, "zpack ✅ 压缩为 ZIP完成");
        assert_eq!(summary.body, "photos.zip\n3 个文件 · 1.5 KB\n位置：/work");
        assert_eq!(summary.reveal_path.as_deref(), Some("/work/photos.zip"));

        let extract = json!({"output_dir": "/work/demo", "file_count": 2, "skipped": 1});
        let summary = build_result_summary(true, "解压归档", "extract", Some(&extract), None, None);
        assert_eq!(summary.body, "demo\n2 个文件 · 跳过已存在 1\n位置：/work");

        let plain = build_result_summary(true, "测试归档", "test", None, None, None);
        assert_eq!(plain.body, "已完成");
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
