//! 解压台的出参计划：体检信封的回读、分卷计数、给引擎的参数与完成摘要。全是纯函数，单测守着；
//! 画面在 view.rs，状态在 state.rs。

use std::path::{Path, PathBuf};

use crate::engine::Reply;
use crate::format::human_size;
use crate::paths::{file_name, parent_dir};
use crate::tasks::TaskInfo;

/// 分卷首页的后缀
const FIRST_VOLUME_SUFFIX: &str = ".001";

/// 体检没成时的几句话
const PROBE_UNAVAILABLE: &str = "预览不可用";
const PROBE_UNRECOGNIZED: &str = "无法识别的归档";

/// 引擎说「这种格式没有内容清单」时的那几个字（单文件压缩流 / uuencode）
const NO_LISTING: &str = "没有内容清单";

/// 什么都没解出来、也没有跳过时的摘要
const SUMMARY_DONE: &str = "解压完成";

/// 归档的体检结果（`zpack info` 的信封 + 壳自己数的分卷）
#[derive(Clone, Debug, PartialEq)]
pub struct Inspect {
    /// 格式（zip / tar.gz / 7z / rar …，魔数识别）
    pub format: String,
    pub file_count: u64,
    /// 解压后的总大小
    pub total_bytes: u64,
    pub encrypted: bool,
    /// 分卷数（单卷是 1）
    pub volumes: usize,
    /// 体检没成的原因；空串 = 成功
    pub error: String,
}

impl Inspect {
    /// 体检行的话。体检没成不拦解压：原因照写，并说明仍可尝试
    pub fn text(&self) -> String {
        if !self.error.is_empty() {
            // 单文件压缩流（gzip / bzip2 / xz …）没有内容清单：引擎那句话已经说了可以直接解压，照用
            if self.error.contains(NO_LISTING) {
                return self.error.clone();
            }
            return format!("{}，仍可尝试解压", self.error);
        }
        let mut text = format!(
            "{} · {} 个文件 · 解压后 {}",
            self.format.to_uppercase(),
            self.file_count,
            human_size(self.total_bytes)
        );
        if self.volumes > 1 {
            text.push_str(&format!(" · 共 {} 卷", self.volumes));
        }
        if self.encrypted {
            text.push_str(" · 已加密");
        }
        text
    }

    /// 体检成功、而且引擎报了加密（密码行的提示语按它区分）
    pub fn is_encrypted(&self) -> bool {
        self.error.is_empty() && self.encrypted
    }

    /// 归档行行尾槽里的话：分卷集报卷数；单卷是 None（调用方显示归档本体的体积）
    pub fn volume_label(&self) -> Option<String> {
        (self.volumes > 1).then(|| format!("共 {} 卷", self.volumes))
    }
}

/// 一条 `info` 命令的结果 → 体检结果。命令没跑起来（引擎找不到、起不来）与引擎报错都是
/// 体检没成，原因照搬；其它一律「预览不可用」，成功却读不出格式是「无法识别的归档」
pub fn inspect_of(outcome: Result<&Reply, &str>, volumes: usize) -> Inspect {
    let failed = |error: String| Inspect {
        format: String::new(),
        file_count: 0,
        total_bytes: 0,
        encrypted: false,
        volumes,
        error,
    };
    match outcome {
        Err(reason) => failed(reason_or_default(reason)),
        Ok(reply) if !reply.is_ok() => failed(
            reply
                .error_info
                .clone()
                .unwrap_or_else(|| PROBE_UNAVAILABLE.to_owned()),
        ),
        // 成功了却没有格式一项：当体检没成（没有格式的体检行是半截话）
        Ok(reply) => match reply.data_value().filter(|data| data["format"].is_string()) {
            Some(data) => Inspect {
                format: data["format"].as_str().unwrap_or_default().to_owned(),
                file_count: data["file_count"].as_u64().unwrap_or(0),
                total_bytes: data["total_uncompressed"].as_u64().unwrap_or(0),
                encrypted: data["encrypted"].as_bool().unwrap_or(false),
                volumes,
                error: String::new(),
            },
            None => failed(PROBE_UNRECOGNIZED.to_owned()),
        },
    }
}

/// 没跑起来的原因；一句话都没留时兜底
fn reason_or_default(reason: &str) -> String {
    if reason.is_empty() {
        PROBE_UNAVAILABLE.to_owned()
    } else {
        reason.to_owned()
    }
}

/// 分卷集探测：路径以 `.001` 结尾时数同基名的连续序号卷（`.001`、`.002`…缺了就停）；
/// 不是分卷、或一卷都数不到，都算 1
pub fn count_volumes(path: &str) -> usize {
    let Some(base) = path.strip_suffix(FIRST_VOLUME_SUFFIX) else {
        return 1;
    };
    let dir = parent_dir(base);
    let stem = file_name(base);
    let mut volumes = 0;
    let mut index = 1;
    while Path::new(&dir).join(format!("{stem}.{index:03}")).exists() {
        volumes += 1;
        index += 1;
    }
    volumes.max(1)
}

/// 这一次解压怎么派给引擎
#[derive(Debug, PartialEq, Eq)]
pub struct Dispatch {
    /// 给引擎的参数（不含程序名）
    pub args: Vec<String>,
    /// 引擎的工作目录：智能解压时是归档所在目录，否则沿用壳的
    pub working_dir: Option<PathBuf>,
    /// 结果回来之前卡片上的目录（成功后以引擎信封为准）
    pub folder: String,
}

/// 派发计划。解压位置填了：`--output` 带上，引擎直接解进那个目录。没填：不带 `--output`，
/// 引擎走智能解压（单根直落、散装包一层），工作目录设成归档所在目录——落在归档旁。
/// 密码非空才带
pub fn dispatch(archive: &str, out_dir: &str, password: &str) -> Dispatch {
    let out_dir = out_dir.replace(['\n', '\r'], "");
    let out_dir = out_dir.trim();
    if out_dir.is_empty() {
        let beside = parent_dir(archive);
        Dispatch {
            args: arguments(archive, None, password),
            working_dir: Some(PathBuf::from(&beside)),
            folder: beside,
        }
    } else {
        Dispatch {
            args: arguments(archive, Some(out_dir), password),
            working_dir: None,
            folder: out_dir.to_owned(),
        }
    }
}

/// 给引擎的参数：`extract <归档>`，位置与密码有才带
fn arguments(archive: &str, out_dir: Option<&str>, password: &str) -> Vec<String> {
    let mut arguments: Vec<String> = vec!["extract".to_owned(), archive.to_owned()];
    if let Some(out_dir) = out_dir {
        arguments.push("--output".to_owned());
        arguments.push(out_dir.to_owned());
    }
    if !password.is_empty() {
        arguments.push("--password".to_owned());
        arguments.push(password.to_owned());
    }
    arguments
}

/// 解压成功后从信封里读出产物与摘要：产物目录以引擎为准（「显示」才指得到）；摘要是
/// 「N 个文件 · 体积」，跳过了几个已存在的跟着报，一个新文件都没解出时如实说
pub fn summarize(reply: &Reply, task: &mut TaskInfo) {
    if let Some(output) = reply.data_str("output") {
        task.folder = Some(parent_dir(&output));
        task.product = Some(output);
    }
    let file_count = reply.data_u64("file_count").unwrap_or(0);
    let skipped = reply.data_u64("skipped").unwrap_or(0);
    let size = human_size(reply.data_u64("size_bytes").unwrap_or(0));
    task.result = Some(match (file_count, skipped) {
        (0, 0) => SUMMARY_DONE.to_owned(),
        (0, skipped) => format!("没有新文件（已存在的 {skipped} 项已跳过）"),
        (file_count, 0) => format!("{file_count} 个文件 · {size}"),
        (file_count, skipped) => format!("{file_count} 个文件 · {size} · 跳过 {skipped}"),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::TaskState;

    /// 一个用例一个草稿目录
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "zpack-extract-plan-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 一条结果：退出码与信封里的两段
    fn reply(exit_code: i32, data: Option<&str>, error_info: Option<&str>) -> Reply {
        Reply {
            exit_code,
            data: data.map(str::to_owned),
            error_info: error_info.map(str::to_owned),
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        }
    }

    /// 成功的体检信封
    const INFO: &str = r#"{"format":"tar.gz","entry_count":2,"file_count":2,"dir_count":0,"total_uncompressed":3145728,"encrypted":false}"#;

    /// 体检成功：格式大写、文件数、解压后的体积；分卷集与加密归档各加一句
    #[test]
    fn successful_inspect_reads_the_envelope() {
        let plain = inspect_of(Ok(&reply(0, Some(INFO), None)), 1);
        assert_eq!(plain.format, "tar.gz");
        assert!(!plain.is_encrypted());
        assert_eq!(plain.text(), "TAR.GZ · 2 个文件 · 解压后 3MB");

        let split = inspect_of(Ok(&reply(0, Some(INFO), None)), 3);
        assert_eq!(split.text(), "TAR.GZ · 2 个文件 · 解压后 3MB · 共 3 卷");
        assert_eq!(split.volume_label().as_deref(), Some("共 3 卷"));
        assert_eq!(plain.volume_label(), None, "单卷的行尾显示归档本体的体积");

        let locked = inspect_of(
            Ok(&reply(
                0,
                Some(r#"{"format":"zip","file_count":1,"total_uncompressed":0,"encrypted":true}"#),
                None,
            )),
            1,
        );
        assert!(locked.is_encrypted());
        assert_eq!(locked.text(), "ZIP · 1 个文件 · 解压后 0B · 已加密");
    }

    /// 体检没成：引擎的原因照搬（仍可尝试解压）；读不出格式、没有原因时各有兜底
    #[test]
    fn failed_inspect_keeps_the_engine_verdict() {
        let verdict = "无法识别的归档格式: /tmp/note.txt（支持 zip/7z/rar/tar 系）";
        let unrecognized = inspect_of(Ok(&reply(1, None, Some(verdict))), 1);
        assert_eq!(unrecognized.error, verdict);
        assert!(!unrecognized.is_encrypted());
        assert_eq!(unrecognized.text(), format!("{verdict}，仍可尝试解压"));

        let bare = inspect_of(Ok(&reply(1, None, None)), 1);
        assert_eq!(bare.error, "预览不可用");
        assert_eq!(
            inspect_of(Ok(&reply(0, None, None)), 1).error,
            "无法识别的归档"
        );
        assert_eq!(
            inspect_of(Ok(&reply(0, Some(r#"{"file_count":1}"#), None)), 1).error,
            "无法识别的归档",
            "成功了却没有格式一项"
        );
        assert_eq!(
            inspect_of(Err("起不了引擎 /x：拒绝访问"), 1).error,
            "起不了引擎 /x：拒绝访问"
        );
        assert_eq!(inspect_of(Err(""), 1).error, "预览不可用");

        // 单文件压缩流：引擎一句话说清了，照用，不再劝「仍可尝试」
        let stream = inspect_of(
            Ok(&reply(
                1,
                None,
                Some("gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验"),
            )),
            1,
        );
        assert_eq!(
            stream.text(),
            "gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验"
        );
    }

    /// 分卷计数：从 `.001` 起连续数；不是首页、缺了卷、只有一卷都按单卷算
    #[test]
    fn volumes_are_counted_from_the_first_one() {
        let scratch = Scratch::new();
        for name in ["a.zip.001", "a.zip.002", "a.zip.003", "a.zip.005"] {
            std::fs::write(scratch.0.join(name), b"x").expect("写文件");
        }
        let at = |name: &str| scratch.0.join(name).to_string_lossy().into_owned();
        assert_eq!(count_volumes(&at("a.zip.001")), 3, "数到缺卷为止");
        assert_eq!(count_volumes(&at("a.zip.002")), 1, "不是分卷首页");
        assert_eq!(count_volumes(&at("b.zip.001")), 1, "一卷都没有");
        assert_eq!(count_volumes(&at("a.zip")), 1);
    }

    /// 派发：没填位置 = 不带 `--output`、工作目录在归档旁；填了 = 带上、解进去；密码有才带
    #[test]
    fn dispatch_follows_the_location_field() {
        assert_eq!(
            dispatch("/tmp/work/a.zip", "", ""),
            Dispatch {
                args: vec!["extract".to_owned(), "/tmp/work/a.zip".to_owned()],
                working_dir: Some(PathBuf::from("/tmp/work")),
                folder: "/tmp/work".to_owned(),
            }
        );
        assert_eq!(
            dispatch("/tmp/work/a.zip", " \n/tmp/out\t", "pw"),
            Dispatch {
                args: vec![
                    "extract".to_owned(),
                    "/tmp/work/a.zip".to_owned(),
                    "--output".to_owned(),
                    "/tmp/out".to_owned(),
                    "--password".to_owned(),
                    "pw".to_owned(),
                ],
                working_dir: None,
                folder: "/tmp/out".to_owned(),
            }
        );
        // 没有目录段的路径：归档在当前目录
        assert_eq!(dispatch("a.zip", "", "").folder, ".");
    }

    /// 摘要：文件数与体积；跳过了已存在的跟着报；一个都没解出时如实说；产物目录以信封为准
    #[test]
    fn summarize_reports_files_and_skips() {
        let mut task = TaskInfo {
            id: "task-1".to_owned(),
            title: "l.zip".to_owned(),
            verb: "解压".to_owned(),
            state: TaskState::Running,
            percent: None,
            detail: String::new(),
            result: None,
            folder: Some("/guessed".to_owned()),
            product: Some("/guessed".to_owned()),
        };
        let data = |fields: &str| format!(r#"{{"output":"/tmp/out/l","file_count":{fields}}}"#);

        summarize(
            &reply(0, Some(&data("2,\"size_bytes\":6,\"skipped\":0")), None),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("2 个文件 · 6B"));
        assert_eq!(task.product.as_deref(), Some("/tmp/out/l"));
        assert_eq!(task.folder.as_deref(), Some("/tmp/out"));

        summarize(
            &reply(0, Some(&data("0,\"size_bytes\":0,\"skipped\":2")), None),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("没有新文件（已存在的 2 项已跳过）")
        );

        summarize(
            &reply(0, Some(&data("1,\"size_bytes\":3,\"skipped\":1")), None),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("1 个文件 · 3B · 跳过 1"));

        // 信封读不出来（不该发生）：只说解压完成，产物留在派发时的猜测上
        task.product = Some("/guessed".to_owned());
        summarize(&reply(0, None, None), &mut task);
        assert_eq!(task.result.as_deref(), Some("解压完成"));
        assert_eq!(task.product.as_deref(), Some("/guessed"));
    }
}
