//! 原子落盘：先写同目录的临时文件，再 rename 覆盖目标——读的一方永远只会看到完整文件。
//!
//! 任务文件与收件箱都走这里（与 macOS 的 `.atomic` 写入 + `moveItem` 发布同一个语义）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 临时文件的后缀（点开头，发布前不可见）
const TEMP_SUFFIX: &str = ".tmp";

/// 目标文件旁边的临时文件路径 `<目录>/.<文件名>.tmp`
pub fn temp_path_for(target: &Path) -> PathBuf {
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(format!(".{file_name}{TEMP_SUFFIX}"))
}

/// 把文本原子写到目标：建好父目录，写临时文件，再 rename 覆盖
pub fn write_text_atomic(target: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = temp_path_for(target);
    fs::write(&temp_path, text)?;
    match fs::rename(&temp_path, target) {
        Ok(()) => Ok(()),
        Err(error) => {
            // 发布失败就不留半截临时文件
            let _ = fs::remove_file(&temp_path);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_path_is_a_hidden_sibling() {
        let target = Path::new(r"C:\data\job-1.json");
        assert_eq!(temp_path_for(target), Path::new(r"C:\data\.job-1.json.tmp"));
    }

    #[test]
    fn write_text_atomic_creates_parents_and_replaces_existing() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let target = scratch.path().join("a").join("b").join("job.json");
        write_text_atomic(&target, "first").expect("首次写入");
        write_text_atomic(&target, "second").expect("覆盖写入");
        assert_eq!(fs::read_to_string(&target).unwrap(), "second");
        let leftovers: Vec<String> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, vec!["job.json".to_owned()], "不该残留临时文件");
    }
}
