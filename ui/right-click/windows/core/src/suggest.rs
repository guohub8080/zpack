//! `zpack suggest` 的调用与输出解码。
//!
//! 输出契约见 `rust-core/src/tools/suggestcmd.rs`：stdout 恒一条信封
//! `{"is_success":true,"data":{"kind_label":…,"headline":…,"items":[…],"primary":[…],"more":[…],"universal":[…]}}`；
//! `suggest` 属静默启动命令，stderr 不出起跑行。字段名即 wire 名（snake_case），这里只读不改。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// `zpack suggest` 的超时：超时即放弃推荐计划，菜单降级为固定项（资源管理器进程里不能久等）
pub const SUGGEST_TIMEOUT: Duration = Duration::from_secs(3);

/// 选中项超过此数时给 `zpack suggest` 加 `--no-probe`，跳过磁盘探测（与 macOS FinderSync 的 60 一致）
pub const FAST_NO_PROBE_THRESHOLD: usize = 60;

/// Windows 命令行的硬上限（`CreateProcess` 的 `lpCommandLine` 字符数）
pub const WINDOWS_COMMAND_LINE_LIMIT: usize = 32_767;

/// 拼命令行时给可执行文件路径、引号与转义留的余量：估算长度超过「上限 − 余量」就不拼路径
pub const COMMAND_LINE_SAFETY_MARGIN: usize = 2_000;

/// Windows：不给控制台程序开窗口——从没有控制台的进程（资源管理器、宿主）里起 zpack 会闪黑窗
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 轮询引擎是否结束的间隔
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// 截进错误信息里的 stdout 长度上限（字符数）
const OUTPUT_EXCERPT_CHARS: usize = 200;

/// 引擎取不到推荐计划的原因
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestError {
    /// 引擎不可执行（路径不存在或不是文件）
    EngineMissing(PathBuf),
    /// 拼出的命令行超过 Windows 上限，无法把全部选中路径交给引擎
    CommandLineTooLong,
    /// 超过超时仍未返回（引擎已被结束）
    Timeout,
    /// 引擎非 0 退出且 stdout 没有可读的失败信封
    EngineFailed(i32),
    /// stdout 不是合法信封
    InvalidOutput(String),
    /// 信封报告失败
    Reported(String),
    /// 启动进程等系统错误
    Io(String),
}

impl std::fmt::Display for SuggestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SuggestError::EngineMissing(engine) => write!(formatter, "zpack 引擎不可执行：{}", engine.display()),
            SuggestError::CommandLineTooLong => formatter.write_str("选中路径太多，命令行超过 Windows 上限"),
            SuggestError::Timeout => formatter.write_str("zpack suggest 超时"),
            SuggestError::EngineFailed(code) => write!(formatter, "zpack suggest 退出码异常：{code}"),
            SuggestError::InvalidOutput(excerpt) => write!(formatter, "zpack suggest JSON 解码失败：{excerpt}"),
            SuggestError::Reported(message) => write!(formatter, "zpack suggest 报告失败：{message}"),
            SuggestError::Io(message) => write!(formatter, "启动 zpack suggest 失败：{message}"),
        }
    }
}

impl std::error::Error for SuggestError {}

/// `zpack suggest` 成功信封里的 `data`（`items` 一并解码只为校验契约，菜单不用它）
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct SuggestPlan {
    #[serde(default)]
    pub kind_label: String,
    #[serde(default)]
    pub headline: String,
    #[serde(default)]
    pub items: Vec<SuggestItem>,
    #[serde(default)]
    pub primary: Vec<SuggestAction>,
    #[serde(default)]
    pub more: Vec<SuggestAction>,
    #[serde(default)]
    pub universal: Vec<SuggestAction>,
}

/// 推荐计划里的一个动作；`mode` 取 `"direct"`（带 `cli_args` 可后台直跑）或 `"gui"`（要桌面壳页面交互）
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct SuggestAction {
    pub page_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub hash_mode: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub cli_args: Option<Vec<String>>,
}

/// 推荐计划里的一个选中项分类（`extension` 仅在非空时出现在输出里）
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct SuggestItem {
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub exists: bool,
    pub kind: String,
    #[serde(default)]
    pub kind_name: String,
    #[serde(default)]
    pub detected_by_magic: bool,
    #[serde(default)]
    pub extension: Option<String>,
}

/// 信封外壳：成功带 `data`，失败带 `error_info`
#[derive(Debug, Deserialize)]
struct SuggestEnvelope {
    #[serde(default)]
    is_success: bool,
    #[serde(default)]
    data: Option<SuggestPlan>,
    #[serde(default)]
    error_info: Option<String>,
}

/// 拼 `zpack suggest [--no-probe] -- <paths...>` 的参数表
pub fn build_arguments(paths: &[String]) -> Vec<String> {
    let mut arguments = Vec::with_capacity(paths.len() + 3);
    arguments.push("suggest".to_owned());
    if paths.len() > FAST_NO_PROBE_THRESHOLD {
        arguments.push("--no-probe".to_owned());
    }
    arguments.push("--".to_owned());
    arguments.extend(paths.iter().cloned());
    arguments
}

/// 估算命令行长度（字符数）：每段按「引号包裹 + 一个空格」计，足够判断是否逼近上限
pub fn estimate_command_line_length(engine: &Path, arguments: &[String]) -> usize {
    let argument_length: usize = arguments.iter().map(|argument| argument.chars().count() + 3).sum();
    engine.to_string_lossy().chars().count() + 3 + argument_length
}

/// 解码 `zpack suggest` 的 stdout（含尾换行）
pub fn parse_plan(stdout: &[u8]) -> Result<SuggestPlan, SuggestError> {
    let envelope: SuggestEnvelope = serde_json::from_slice(stdout).map_err(|_| {
        SuggestError::InvalidOutput(
            String::from_utf8_lossy(stdout)
                .chars()
                .take(OUTPUT_EXCERPT_CHARS)
                .collect(),
        )
    })?;
    if !envelope.is_success {
        return Err(SuggestError::Reported(
            envelope
                .error_info
                .unwrap_or_else(|| "zpack suggest 报告失败".to_owned()),
        ));
    }
    envelope
        .data
        .ok_or_else(|| SuggestError::InvalidOutput("信封缺 data".to_owned()))
}

/// 单次调用 `zpack suggest -- <paths...>` 取推荐计划：引擎不是文件、命令行超长、超时都返回错误，由调用方降级
pub fn fetch_plan(engine: &Path, paths: &[String], timeout: Duration) -> Result<SuggestPlan, SuggestError> {
    if !engine.is_file() {
        return Err(SuggestError::EngineMissing(engine.to_path_buf()));
    }
    let arguments = build_arguments(paths);
    if estimate_command_line_length(engine, &arguments)
        > WINDOWS_COMMAND_LINE_LIMIT - COMMAND_LINE_SAFETY_MARGIN
    {
        return Err(SuggestError::CommandLineTooLong);
    }
    let mut command = Command::new(engine);
    command
        .args(&arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|io_error| SuggestError::Io(io_error.to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SuggestError::Io("引擎的标准输出没接上管道".to_owned()))?;
    let reader = thread::spawn(move || read_to_end(stdout));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(io_error) => {
                stop_engine(&mut child);
                return Err(SuggestError::Io(io_error.to_string()));
            }
        }
        if Instant::now() >= deadline {
            stop_engine(&mut child);
            return Err(SuggestError::Timeout);
        }
        thread::sleep(POLL_INTERVAL);
    };
    let stdout_bytes = reader.join().unwrap_or_default();

    let parsed = parse_plan(&stdout_bytes);
    if status.success() {
        return parsed;
    }
    Err(match parsed {
        Err(error @ SuggestError::Reported(_)) => error,
        _ => SuggestError::EngineFailed(status.code().unwrap_or(-1)),
    })
}

/// 结束引擎并回收，绝不留一个没人看的进程
fn stop_engine(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 把管道读到头（引擎退出后管道关闭即返回）
fn read_to_end(mut stdout: ChildStdout) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = stdout.read_to_end(&mut buffer);
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 引擎对单个 zip 的真实输出形状（契约见 suggestcmd.rs 的 action_json）
    const SINGLE_ZIP_STDOUT: &str = "{\"is_success\":true,\"data\":{\"kind_label\":\"ZIP 压缩归档\",\"headline\":\"可解压\",\"items\":[{\"path\":\"/work/demo.zip\",\"is_dir\":false,\"exists\":true,\"kind\":\"archive\",\"kind_name\":\"ZIP 压缩归档\",\"detected_by_magic\":false,\"extension\":\"zip\"}],\"primary\":[{\"page_id\":\"extract\",\"title\":\"解压归档\",\"description\":\"解到同级目录\",\"badge\":\"推荐\",\"mode\":\"direct\",\"cli_args\":[\"extract\",\"/work/demo.zip\"]},{\"page_id\":\"archive\",\"title\":\"归档浏览\",\"description\":\"浏览内容\",\"mode\":\"gui\"}],\"more\":[],\"universal\":[{\"page_id\":\"compress\",\"title\":\"压缩打包\",\"description\":\"重新打包\",\"mode\":\"direct\",\"cli_args\":[\"compress\"]}]}}\n";

    fn paths_of(count: usize) -> Vec<String> {
        (0..count).map(|idx| format!("/work/file-{idx}.bin")).collect()
    }

    #[test]
    fn build_arguments_inserts_double_dash_and_marks_no_probe_only_above_threshold() {
        let below = build_arguments(&paths_of(FAST_NO_PROBE_THRESHOLD));
        assert_eq!(below[0], "suggest");
        assert_eq!(below[1], "--");
        assert!(!below.contains(&"--no-probe".to_owned()));

        let above = build_arguments(&paths_of(FAST_NO_PROBE_THRESHOLD + 1));
        assert_eq!(above[0], "suggest");
        assert_eq!(above[1], "--no-probe");
        assert_eq!(above[2], "--");
        assert_eq!(above.len(), FAST_NO_PROBE_THRESHOLD + 4);
    }

    #[test]
    fn parse_plan_decodes_success_envelope() {
        let plan = parse_plan(SINGLE_ZIP_STDOUT.as_bytes()).expect("应解码成功");
        assert_eq!(plan.kind_label, "ZIP 压缩归档");
        assert_eq!(plan.primary.len(), 2);
        assert_eq!(plan.primary[0].cli_args.as_deref(), Some(&["extract".to_owned(), "/work/demo.zip".to_owned()][..]));
        assert_eq!(plan.primary[1].cli_args, None);
        assert_eq!(plan.items[0].extension.as_deref(), Some("zip"));
    }

    #[test]
    fn parse_plan_reports_failure_envelope_and_rejects_garbage() {
        let reported = parse_plan(
            "{\"is_success\":false,\"error_info\":\"用法: zpack suggest <路径...> [--no-probe]\"}\n".as_bytes(),
        );
        assert_eq!(reported, Err(SuggestError::Reported("用法: zpack suggest <路径...> [--no-probe]".to_owned())));

        let garbage = parse_plan(b"not json at all");
        assert!(matches!(garbage, Err(SuggestError::InvalidOutput(_))));

        let missing_data = parse_plan(b"{\"is_success\":true}");
        assert_eq!(missing_data, Err(SuggestError::InvalidOutput("信封缺 data".to_owned())));
    }

    #[test]
    fn parse_plan_defaults_absent_lists_and_keeps_item_without_extension() {
        let plan = parse_plan(b"{\"is_success\":true,\"data\":{\"items\":[{\"path\":\"/work/noext\",\"kind\":\"other\"}]}}\n")
            .expect("应解码成功");
        assert_eq!(plan.kind_label, "");
        assert!(plan.primary.is_empty() && plan.more.is_empty() && plan.universal.is_empty());
        assert_eq!(plan.items[0].extension, None);
    }

    #[test]
    fn estimate_command_line_length_grows_with_paths_and_flags_overflow() {
        let engine = Path::new(r"C:\Program Files\zpack\resources\zpack.exe");
        let short = estimate_command_line_length(engine, &build_arguments(&paths_of(3)));
        assert!(short < 400, "短命令行估算应当很小：{short}");

        // 600 条长路径拼出来远超 32767 的上限
        let long_paths: Vec<String> = (0..600).map(|idx| format!("C:\\some\\rather\\long\\directory\\name-{idx}\\file-with-a-long-name.bin")).collect();
        let long = estimate_command_line_length(engine, &build_arguments(&long_paths));
        assert!(long > WINDOWS_COMMAND_LINE_LIMIT - COMMAND_LINE_SAFETY_MARGIN, "长命令行估算应超过安全阈值：{long}");
    }

    #[test]
    fn fetch_plan_rejects_missing_engine_before_spawning() {
        let error = fetch_plan(Path::new(r"Z:\definitely\missing\zpack.exe"), &paths_of(1), SUGGEST_TIMEOUT);
        assert_eq!(error, Err(SuggestError::EngineMissing(PathBuf::from(r"Z:\definitely\missing\zpack.exe"))));
    }
}
