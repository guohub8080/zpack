//! 产物的落点：先写同目录、同扩展名的临时文件，成功后改名顶上去。
//!
//! 四个引擎共用这一条规矩（媒体家族同款）：没提交就析构 = 删掉半成品；失败时输出路径上已有的文件
//! 一个字节都不动。Go 的内置引擎直接写目标路径、失败再删——删的可能是用户原有的文件；
//! 外部引擎更是让 soffice 直接往目标目录里写。

use std::sync::atomic::{AtomicU64, Ordering};

use crate::contract::gopath;

/// 临时文件名的序号（进程内递增）
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) struct StagedOutput {
    temp_path: String,
    final_path: String,
    committed: bool,
}

impl StagedOutput {
    /// 临时文件落在输出的同目录：`.zpack-<pid>-<序号><输出扩展名>`——扩展名要保持，
    /// 引擎靠它定产物的格式
    pub fn new(output: &str) -> Self {
        let temp_name = format!(
            ".zpack-{}-{}{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
            gopath::ext(output)
        );
        Self {
            temp_path: gopath::join(&[&gopath::dir(output), &temp_name]),
            final_path: output.to_string(),
            committed: false,
        }
    }

    /// 引擎该写的位置
    pub fn temp_path(&self) -> &str {
        &self.temp_path
    }

    /// 改名覆盖目标
    pub fn commit(mut self) -> Result<(), String> {
        std::fs::rename(&self.temp_path, &self.final_path).map_err(|rename_err| {
            format!(
                "写入输出失败: {}",
                gopath::go_path_error("rename", &self.final_path, &rename_err)
            )
        })?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

/// 用完即删的目录（成功失败都清——输出信封后进程即退，外层清理不会运行）
pub(crate) struct RemoveTreeOnDrop(std::path::PathBuf);

impl RemoveTreeOnDrop {
    pub fn new(path: std::path::PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for RemoveTreeOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 临时文件：同目录、同扩展名；没提交就清掉，提交后顶替目标
    #[test]
    fn staged_output_lives_beside_its_target() {
        let base = std::env::temp_dir().join(format!("zpack-office-staged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("建临时目录");
        let output = base.join("out.docx").to_string_lossy().into_owned();
        std::fs::write(&output, b"old").expect("造旧文件");

        let staged = StagedOutput::new(&output);
        let temp_path = staged.temp_path().to_string();
        let temp_path_obj = std::path::Path::new(&temp_path);
        assert_eq!(temp_path_obj.parent(), Some(base.as_path()));
        assert!(
            temp_path_obj
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".zpack-"))
        );
        assert!(temp_path.ends_with(".docx"));
        std::fs::write(&temp_path, b"half").expect("写半成品");
        drop(staged);
        assert!(
            !std::path::Path::new(&temp_path).exists(),
            "没提交要清掉半成品"
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"old", "旧文件原样留着");

        let staged = StagedOutput::new(&output);
        std::fs::write(staged.temp_path(), b"new").expect("写产物");
        staged.commit().expect("提交");
        assert!(!std::path::Path::new(&temp_path).exists());
        assert_eq!(std::fs::read(&output).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&base);
    }
}
