//! 扩展 → 宿主的任务文件：与 macOS `zpack-job.json` 同一个 schema（snake_case）。
//!
//! 落在 `%LOCALAPPDATA%\zpack\explorer-menu\job-*.json`：资源管理器进程里只做「写文件 + 拉起宿主」，
//! 宿主取单即删。macOS 把任务写进沙箱容器再让宿主轮询，是没有参数通道下的妥协；Windows 没有沙箱，
//! 任务文件路径直接作为参数交给宿主。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::menu::{JobMode, MenuAction};

/// 任务文件名的固定前缀
const JOB_FILE_PREFIX: &str = "job-";

/// 任务文件扩展名
const JOB_FILE_EXTENSION: &str = "json";

/// 宿主接单的命令行旗标：`zpack-explorer-host --zpack-job-file <路径>`（与 macOS 宿主同名）
pub const JOB_FILE_FLAG: &str = "--zpack-job-file";

/// 宿主接到的任务：`mode` 决定走桌面壳还是直接执行
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct HostJob {
    pub mode: JobMode,
    pub title: String,
    pub page_id: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_args: Option<Vec<String>>,
}

impl HostJob {
    /// 由菜单动作和选中路径生成；gui 动作不带 `cli_args`
    pub fn from_action(action: &MenuAction, paths: &[String]) -> HostJob {
        HostJob {
            mode: action.mode,
            title: action.title.clone(),
            page_id: action.page_id.clone(),
            paths: paths.to_vec(),
            hash_mode: action.hash_mode.clone(),
            cli_args: if action.mode.is_direct() {
                action.cli_args.clone()
            } else {
                None
            },
        }
    }

    /// 序列化成任务文件正文；序列化失败只会得到空串，宿主会按读不出任务处理
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// 解析任务文件正文
    pub fn from_json(text: &str) -> Result<HostJob, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// 原子写到目标路径
    pub fn write_to(&self, target: &Path) -> io::Result<()> {
        fsutil::write_text_atomic(target, &self.to_json())
    }
}

/// 生成不重复的任务文件路径：纳秒时间戳 + 进程号
pub fn new_job_file_path(job_dir: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    job_dir.join(format!(
        "{JOB_FILE_PREFIX}{nanos}-{}.{JOB_FILE_EXTENSION}",
        std::process::id()
    ))
}

/// 任务文件读不出来或解析不了
#[derive(Debug)]
pub enum JobFileError {
    Read(io::Error),
    Parse(serde_json::Error),
}

/// 取单即删：读到就删，解析失败也不留
pub fn claim(target: &Path) -> Result<HostJob, JobFileError> {
    let text = fs::read_to_string(target).map_err(JobFileError::Read)?;
    let _ = fs::remove_file(target);
    HostJob::from_json(&text).map_err(JobFileError::Parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct_action() -> MenuAction {
        MenuAction::new(
            JobMode::Direct,
            "测试归档",
            "校验归档完整性",
            "archive",
            None,
            Some(vec!["test".to_owned(), "D:\\work\\demo.zip".to_owned()]),
        )
    }

    #[test]
    fn job_json_is_snake_case_with_omitted_optionals() {
        let paths = vec!["D:\\work\\demo.zip".to_owned()];
        let job = HostJob::from_action(&direct_action(), &paths);
        assert_eq!(
            job.to_json(),
            r#"{"mode":"direct","title":"测试归档","page_id":"archive","paths":["D:\\work\\demo.zip"],"cli_args":["test","D:\\work\\demo.zip"]}"#
        );

        let gui_action = MenuAction::new(JobMode::Gui, "核对校验清单", "", "hash", Some("manifest"), None);
        let gui_job = HostJob::from_action(&gui_action, &paths);
        assert_eq!(
            gui_job.to_json(),
            r#"{"mode":"gui","title":"核对校验清单","page_id":"hash","paths":["D:\\work\\demo.zip"],"hash_mode":"manifest"}"#
        );
    }

    #[test]
    fn job_json_parses_macos_payload_shape_and_ignores_unknown_fields() {
        let job = HostJob::from_json(
            r#"{"mode":"direct","title":"解压归档","page_id":"extract","paths":["/work/a.zip"],"cli_args":["extract","/work/a.zip"],"verb":"legacy"}"#,
        )
        .expect("应解析 macOS 形状的任务");
        assert_eq!(job.mode, JobMode::Direct);
        assert_eq!(job.page_id, "extract");
        assert_eq!(job.hash_mode, None);
        assert!(HostJob::from_json(r#"{"mode":"direct","title":"x","page_id":"y"}"#).is_err(), "缺 paths 应报错");
    }

    #[test]
    fn write_then_claim_round_trip_and_claim_deletes_file() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let target = new_job_file_path(scratch.path());
        assert!(target.parent() == Some(scratch.path()));
        let job = HostJob::from_action(&direct_action(), &["/work/demo.zip".to_owned()]);
        job.write_to(&target).expect("写任务文件");

        let claimed = claim(&target).expect("取单");
        assert_eq!(claimed, job);
        assert!(!target.exists(), "取单即删");
        assert!(matches!(claim(&target), Err(JobFileError::Read(_))), "二次取单必须读不到");
    }

    #[test]
    fn claim_removes_unparseable_file() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let target = scratch.path().join("job-bad.json");
        fs::write(&target, "{not json").expect("写坏文件");
        assert!(matches!(claim(&target), Err(JobFileError::Parse(_))));
        assert!(!target.exists());
    }
}
