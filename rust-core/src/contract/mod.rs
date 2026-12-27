//! 契约层：CLI 与 GUI 共用的命令入口。
//!
//! - `run(argv, hooks)` 是纯函数形态：吃参数、返回「CLI 会打印的 stdout 字节 + 退出码」。
//!   命令内部不写流、不退出进程——CLI 入口负责写出；GUI 起的也是这个 CLI，把它的字节转成事件
//!   （`rust-gui/src/engine`）。
//! - 路由是 cobra 1.10 语义的移植（根级旗标、`--help` 恒可用、未知命令的建议列表、
//!   `help` 与 `completion` 两个框架自带命令）。行为以 Go CLI 的实测输出为准，
//!   测试见 `tests/cli_golden.rs`。补全脚本与隐藏命令 `__complete` 见 `completion`。
//! - 命令都已迁移到 Rust；依赖本平台没接的引擎库的调用，开发期可以转给 Go（SPEC §6 第 2 条），产物里没有这条路径。

pub mod args;
pub mod catalog;
pub mod gopath;
pub mod gostr;
pub mod gotext;
pub mod help;
pub mod json;

mod completion;

use std::io::{self, Write};

use catalog::CommandSpec;

/// 一条命令的完整结果：CLI 会打印的字节与退出码
#[derive(Clone, Debug)]
pub struct Outcome {
    /// stdout 的全部字节（信封 JSON 或纯文本，含尾换行；二进制输出原样）
    pub stdout: Vec<u8>,
    /// cobra 风格的错误输出（未知命令、旗标错误）：CLI 写到 stderr
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

impl Outcome {
    /// 成功信封，exit 0
    pub fn success_json(data: &json::Json) -> Self {
        Outcome {
            stdout: json::success(data).into_bytes(),
            stderr: Vec::new(),
            exit_code: 0,
        }
    }

    /// 失败信封，exit 1
    pub fn error(error_info: impl Into<String>) -> Self {
        Outcome {
            stdout: json::failure(&error_info.into()).into_bytes(),
            stderr: Vec::new(),
            exit_code: 1,
        }
    }

    /// 判定类失败：操作完成但结论为否——exit 1，stdout 带完整判定字段
    pub fn verdict_failure(data: &json::Json) -> Self {
        Outcome {
            stdout: json::verdict_failure(data).into_bytes(),
            stderr: Vec::new(),
            exit_code: 1,
        }
    }

    /// 纯文本成功输出（补尾换行），exit 0
    pub fn text(text: impl Into<String>) -> Self {
        Outcome {
            stdout: format!("{}\n", text.into()).into_bytes(),
            stderr: Vec::new(),
            exit_code: 0,
        }
    }

    /// 成功输出且字节原样（帮助文本、二进制；不补换行），exit 0
    pub fn raw(bytes: impl Into<Vec<u8>>) -> Self {
        Outcome {
            stdout: bytes.into(),
            stderr: Vec::new(),
            exit_code: 0,
        }
    }

    /// 只有退出码（`json ok` 这类静默判定）
    pub fn exit(exit_code: i32) -> Self {
        Outcome {
            stdout: Vec::new(),
            stderr: Vec::new(),
            exit_code,
        }
    }
}

/// 发一行过程日志：时间戳在这里统一盖上（引擎代码经 [`LogLine`] 直接走 `log` 通道）
pub fn emit_log(log: &(impl Fn(&LogLine) + ?Sized), message: String) {
    log(&LogLine {
        time: chrono::Local::now(),
        message,
    });
}

/// 过程日志的一行（CLI 加时间戳写 stderr；GUI 的壳把 stderr 行转成事件）
#[derive(Clone, Debug)]
pub struct LogLine {
    /// 本地时间（CLI 的 stderr 行格式：`[YYYY-MM-DD HH:MM:SS]`）
    pub time: chrono::DateTime<chrono::Local>,
    pub message: String,
}

/// 调用方注入的通道：过程日志与标准输入。CLI 接进程流（见 `run_with_process_io`），
/// 测试把它们收进向量
pub struct Hooks {
    /// 过程日志出口。线程安全：进度条跑在自己的线程上，并行解压的工作线程也要发日志
    pub log: std::sync::Arc<dyn Fn(&LogLine) + Send + Sync>,
    /// 读尽标准输入（需要 stdin 的命令才调用）
    pub read_stdin: Box<dyn FnMut() -> io::Result<Vec<u8>>>,
}

/// 接到进程的 stderr 与 stdin 跑一条命令（CLI 二进制入口用）。
/// stderr 行格式 `[YYYY-MM-DD HH:MM:SS] 消息`；写失败不惊动进程（stderr 可被整体丢弃）
pub fn run_with_process_io(argv: &[String]) -> Outcome {
    let log = std::sync::Arc::new(|log_line: &LogLine| {
        let _ = writeln!(
            io::stderr(),
            "[{}] {}",
            log_line.time.format("%Y-%m-%d %H:%M:%S"),
            log_line.message
        );
    });
    let read_stdin = || {
        let mut buffer = Vec::new();
        io::Read::read_to_end(&mut io::stdin().lock(), &mut buffer)?;
        Ok(buffer)
    };
    run(
        argv,
        &mut Hooks {
            log,
            read_stdin: Box::new(read_stdin),
        },
    )
}

impl Hooks {
    /// 发一行过程日志
    pub fn logf(&self, message: impl Into<String>) {
        emit_log(self.log.as_ref(), message.into());
    }
}

/// 全局静默布尔旗标：子命令前后均可出现，不吞后续参数，抑制开始日志与全部过程日志
const QUIET_FLAG: &str = "--quiet";

/// 默认不发「开始执行」日志的纯管道子命令
const SILENT_START_COMMANDS: &[&str] = &["json", "suggest"];

/// 命令入口：`argv` 不含程序名
pub fn run(argv: &[String], hooks: &mut Hooks) -> Outcome {
    // 内部命令（媒体引擎给 ffmpeg / ffprobe 起的子进程走这里）：不进命令目录、不打开始日志——
    // 它的输出流要原样交给父进程
    if let Some(outcome) = crate::tools::run_internal_tool(argv) {
        return outcome;
    }
    // 隐藏命令 `__complete` / `__completeNoDesc`：补全脚本回来要补全项
    if argv
        .first()
        .is_some_and(|first| completion::REQUEST_COMMAND_NAMES.contains(&first.as_str()))
    {
        let no_descriptions = argv[0] == "__completeNoDesc";
        return completion::complete_execute(no_descriptions, &argv[1..], hooks);
    }
    let found = cobra_find(argv);
    let (spec, command_args) = match found {
        Ok(found) => found,
        Err(typed_name) => {
            let stderr = help::unknown_command_error(&typed_name).into_bytes();
            return Outcome {
                stdout: Vec::new(),
                stderr,
                exit_code: 1,
            };
        }
    };
    match spec.path {
        "" => root_execute(&command_args),
        "help" => help_execute(&command_args),
        "completion" => completion_execute(&command_args),
        completion_child if completion_child.starts_with("completion ") => {
            completion_child_execute(spec, &command_args, hooks)
        }
        _ => plain_execute(spec, &command_args, argv, hooks),
    }
}

// ── cobra 的 Find：沿位置参数逐层找子命令 ──

/// cobra `Find` 的移植。返回 (命令, 剩余参数)；根级命令名不存在时返回该名字
pub(crate) fn cobra_find(argv: &[String]) -> Result<(&'static CommandSpec, Vec<String>), String> {
    let root = help::find("").expect("根命令必在目录里");
    let positionals = strip_flags_for_find(argv);
    let Some(first_name) = positionals.first() else {
        return Ok((root, argv.to_vec()));
    };
    let Some(child) = help::find(first_name).or_else(|| catalog::find_extra(first_name)) else {
        return Err(first_name.clone());
    };
    let remaining = args_minus_first_x(argv, first_name);
    if help::children(child.path).is_empty() {
        return Ok((child, remaining));
    }
    // 再往下一层（completion 的 shell 子命令）：名字不存在不是错误，停在当前命令
    let nested = strip_flags_for_find(&remaining);
    if let Some(second_name) = nested.first() {
        let nested_path = format!("{} {second_name}", child.path);
        if let Some(grandchild) = help::find(&nested_path) {
            return Ok((grandchild, args_minus_first_x(&remaining, second_name)));
        }
    }
    Ok((child, remaining))
}

/// cobra `stripFlags` 的移植。此刻任何命令都还没挂上 help 旗标，所以每个不带 `=`
/// 的长旗标、每个两字符短旗标都被当成「带值的旗标」吞掉后一个参数——`--help compress`
/// 因此找不到子命令而落到根命令上（实测：打印根帮助）
pub(crate) fn strip_flags_for_find(argv: &[String]) -> Vec<String> {
    let mut positionals = Vec::new();
    let mut token_idx = 0;
    while token_idx < argv.len() {
        let token = argv[token_idx].as_str();
        token_idx += 1;
        if token == "--" {
            break;
        }
        let swallows_next = token != QUIET_FLAG
            && ((token.starts_with("--") && !token.contains('='))
                || (token.starts_with('-') && !token.contains('=') && token.len() == 2));
        if swallows_next {
            // Go：弹出当前 token 后剩余不足两个即结束（最后一个被当作旗标值）
            if argv.len() - token_idx <= 1 {
                break;
            }
            token_idx += 1;
            continue;
        }
        if !token.is_empty() && !token.starts_with('-') {
            positionals.push(token.to_string());
        }
    }
    positionals
}

/// cobra `argsMinusFirstX` 的移植：去掉首个等于 `target` 的位置参数（跳过「旗标 + 值」对）
pub(crate) fn args_minus_first_x(argv: &[String], target: &str) -> Vec<String> {
    let mut token_idx = 0;
    while token_idx < argv.len() {
        let token = argv[token_idx].as_str();
        if token == "--" {
            break;
        }
        let swallows_next = token != QUIET_FLAG
            && ((token.starts_with("--") && !token.contains('='))
                || (token.starts_with('-') && !token.contains('=') && token.len() == 2));
        if swallows_next {
            token_idx += 2;
            continue;
        }
        if !token.starts_with('-') && token == target {
            let mut rest = argv[..token_idx].to_vec();
            rest.extend_from_slice(&argv[token_idx + 1..]);
            return rest;
        }
        token_idx += 1;
    }
    argv.to_vec()
}

// ── 旗标解析（pflag 的布尔旗标子集）──

/// 布尔旗标定义
pub(crate) struct BoolFlag {
    pub(crate) name: &'static str,
    /// 短旗标字符；None = 只有长形态
    pub(crate) shorthand: Option<char>,
}

const ROOT_FLAGS: &[BoolFlag] = &[
    BoolFlag {
        name: "help",
        shorthand: Some('h'),
    },
    BoolFlag {
        name: "quiet",
        shorthand: None,
    },
    BoolFlag {
        name: "version",
        shorthand: Some('v'),
    },
];
const HELP_FLAGS: &[BoolFlag] = &[
    BoolFlag {
        name: "help",
        shorthand: Some('h'),
    },
    BoolFlag {
        name: "quiet",
        shorthand: None,
    },
];
const COMPLETION_SHELL_FLAGS: &[BoolFlag] = &[
    BoolFlag {
        name: "help",
        shorthand: Some('h'),
    },
    BoolFlag {
        name: "no-descriptions",
        shorthand: None,
    },
];

/// pflag 对布尔旗标的解析结果：旗标取值 + 去掉旗标后的位置参数
pub(crate) struct ParsedFlags {
    values: Vec<(&'static str, bool)>,
    /// 不是旗标的参数；`--` 本身被吃掉，其后的参数原样保留
    pub(crate) positionals: Vec<String>,
}

impl ParsedFlags {
    /// 这个旗标在命令行上出现过（pflag 的 Changed；取值是 false 也算）
    pub(crate) fn changed(&self, flag_name: &str) -> bool {
        self.values.iter().any(|(name, _)| *name == flag_name)
    }

    pub(crate) fn get(&self, flag_name: &str) -> bool {
        self.values
            .iter()
            .rev()
            .find(|(name, _)| *name == flag_name)
            .is_some_and(|(_, value)| *value)
    }
}

/// pflag 的布尔旗标解析（足够覆盖本 CLI 的根级旗标与 completion 族）。出错时返回 pflag 的原文
pub(crate) fn parse_bool_flags(
    argv: &[String],
    flag_defs: &[BoolFlag],
) -> Result<ParsedFlags, String> {
    let mut values: Vec<(&'static str, bool)> = Vec::new();
    let mut positionals: Vec<String> = Vec::new();
    let mut token_idx = 0;
    while token_idx < argv.len() {
        let token = argv[token_idx].as_str();
        token_idx += 1;
        if token == "--" {
            // `--` 结束旗标区：后面的参数全部按位置参数处理
            positionals.extend_from_slice(&argv[token_idx..]);
            break;
        }
        if let Some(name_text) = token.strip_prefix("--") {
            if name_text.is_empty() || name_text.starts_with('-') || name_text.starts_with('=') {
                return Err(format!("bad flag syntax: {token}"));
            }
            let (name, inline_value) = match name_text.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (name_text, None),
            };
            let Some(flag_def) = flag_defs.iter().find(|flag_def| flag_def.name == name) else {
                return Err(format!("unknown flag: --{name}"));
            };
            let flag_text = flag_label(flag_def);
            let value = match inline_value {
                Some(value_text) => parse_bool_value(value_text)
                    .ok_or_else(|| format!("invalid argument {} for {} flag: strconv.ParseBool: parsing {}: invalid syntax", gotext::quote(value_text), gotext::quote(&flag_text), gotext::quote(value_text)))?,
                None => true,
            };
            values.push((flag_def.name, value));
            continue;
        }
        if token.is_empty() || !token.starts_with('-') || token == "-" {
            // 位置参数（单个 `-` 也算）；旗标解析不因此中断（pflag 的 interspersed 缺省行为）
            positionals.push(token.to_string());
            continue;
        }
        if token.starts_with('-') {
            // 短旗标串按字节展开（pflag 同款）：`-hv` 逐个处理；`-h=false` 带值；
            // 布尔旗标恒有缺省值，所以 `-hfoo` 里的其余字符继续当短旗标
            let mut shorthand_rest = &token.as_bytes()[1..];
            while !shorthand_rest.is_empty() {
                let shorthand_byte = shorthand_rest[0];
                let Some(flag_def) = flag_defs
                    .iter()
                    .find(|flag_def| flag_def.shorthand == Some(shorthand_byte as char))
                else {
                    let unknown = format!(
                        "unknown shorthand flag: {} in -{}",
                        gotext::quote_rune(shorthand_byte as char),
                        String::from_utf8_lossy(shorthand_rest)
                    );
                    return Err(unknown);
                };
                let flag_text = flag_label(flag_def);
                // `-f=arg`：等号紧跟在旗标字符之后
                if shorthand_rest.len() > 2 && shorthand_rest[1] == b'=' {
                    let equal_value = &shorthand_rest[2..];
                    let value = parse_bool_value(&String::from_utf8_lossy(equal_value)).ok_or_else(|| {
                        format!("invalid argument {} for {} flag: strconv.ParseBool: parsing {}: invalid syntax", gotext::quote_bytes(equal_value), gotext::quote(&flag_text), gotext::quote_bytes(equal_value))
                    })?;
                    values.push((flag_def.name, value));
                    break;
                }
                values.push((flag_def.name, true));
                shorthand_rest = &shorthand_rest[1..];
            }
        }
    }
    Ok(ParsedFlags {
        values,
        positionals,
    })
}

/// 旗标在报错里的写法：`-h, --help`（有短旗标）或 `--no-descriptions`
fn flag_label(flag_def: &BoolFlag) -> String {
    match flag_def.shorthand {
        Some(shorthand) => format!("-{shorthand}, --{}", flag_def.name),
        None => format!("--{}", flag_def.name),
    }
}

/// `strconv.ParseBool`：接受 1/t/T/TRUE/true/True/0/f/F/FALSE/false/False
pub(crate) fn parse_bool_value(value_text: &str) -> Option<bool> {
    match value_text {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

// ── 各类命令的执行（对应 cobra `execute` 的分叉顺序）──

/// 根命令：help → 版本 → 不可运行故打印帮助
fn root_execute(command_args: &[String]) -> Outcome {
    let root = help::find("").expect("根命令必在目录里");
    let parsed = match parse_bool_flags(command_args, ROOT_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return flag_error_outcome(&message, root),
    };
    if !parsed.get("help") && parsed.get("version") {
        return Outcome::text(format!("{} version {}", help::APP_NAME, crate::version()));
    }
    Outcome::raw(help::help_text(root).into_bytes())
}

/// `zpack help [命令...]`：打印目标命令的帮助；话题不存在时 stderr 报 unknown topic、exit 0
fn help_execute(command_args: &[String]) -> Outcome {
    let help_spec = help::find("help").expect("help 命令必在目录里");
    let parsed = match parse_bool_flags(command_args, HELP_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return flag_error_outcome(&message, help_spec),
    };
    if parsed.get("help") {
        return Outcome::raw(help::help_text(help_spec).into_bytes());
    }
    // 查帮助不打印「开始执行」过程日志；Run 拿到的是去掉旗标之后的参数（`help -- compress` 即 `help compress`）
    match cobra_find(&parsed.positionals) {
        Ok((spec, _)) => Outcome::raw(help::help_text(spec).into_bytes()),
        Err(_) => Outcome {
            stdout: Vec::new(),
            stderr: help::unknown_help_topic_error(&parsed.positionals).into_bytes(),
            exit_code: 0,
        },
    }
}

/// `zpack completion`：不可运行（只有子命令）→ 打印帮助
fn completion_execute(command_args: &[String]) -> Outcome {
    let completion_spec = help::find("completion").expect("completion 命令必在目录里");
    match parse_bool_flags(command_args, HELP_FLAGS) {
        Ok(_) => Outcome::raw(help::help_text(completion_spec).into_bytes()),
        Err(message) => flag_error_outcome(&message, completion_spec),
    }
}

/// `zpack completion <shell>`：`--help` 打印帮助；否则出该 shell 的补全脚本（cobra 的四个子命令）。
/// 旗标错误、`--help`、多余的参数都在开始日志之前处理（cobra 先解析旗标、校验参数，再跑 PersistentPreRun）
fn completion_child_execute(
    spec: &'static CommandSpec,
    command_args: &[String],
    hooks: &mut Hooks,
) -> Outcome {
    let parsed = match parse_bool_flags(command_args, COMPLETION_SHELL_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return flag_error_outcome(&message, spec),
    };
    if parsed.get("help") {
        return Outcome::raw(help::help_text(spec).into_bytes());
    }
    // Args: NoArgs——多余的参数按 unknown command 报
    if let Some(extra) = parsed.positionals.first() {
        let stderr = format!(
            "Error: unknown command {} for {}\n{}\n",
            gotext::quote(extra),
            gotext::quote(&help::command_path(spec)),
            help::usage_string(spec)
        );
        return Outcome {
            stdout: Vec::new(),
            stderr: stderr.into_bytes(),
            exit_code: 1,
        };
    }
    hooks.logf(format!(
        "{} {} 开始执行",
        help::APP_NAME,
        leaf_name(spec.path)
    ));
    // 这个分派只挂在四种 shell 的子命令上，认不出来是命令目录配错了
    let Some(shell) = completion::shell_of(spec) else {
        return Outcome::error(format!("补全命令的 shell 没认出来：{}", spec.path));
    };
    let script = completion::completion_script(shell, !parsed.get("no-descriptions"));
    Outcome::raw(script.into_bytes())
}

/// 剥离 `--quiet` 布尔旗标（遇到 `--` 停止剥离，尊重其后的字面位置参数）
fn strip_quiet_flag(command_args: &[String]) -> (Vec<String>, bool) {
    let mut cleaned = Vec::with_capacity(command_args.len());
    let mut quiet = false;
    let mut after_double_dash = false;
    for arg in command_args {
        if !after_double_dash && arg == "--" {
            after_double_dash = true;
            cleaned.push(arg.clone());
            continue;
        }
        if !after_double_dash && arg == QUIET_FLAG {
            quiet = true;
            continue;
        }
        cleaned.push(arg.clone());
    }
    (cleaned, quiet)
}

/// 从 `ffmpeg` 透明代理的参数里仅剥离出现在子命令名之前的全局 `--quiet`，保留 `ffmpeg` 之后全部原版参数
fn strip_leading_quiet_before_command(
    argv: &[String],
    command_args: &[String],
    command_name: &str,
) -> (Vec<String>, bool) {
    let leading_quiet_count = argv
        .iter()
        .take_while(|arg| arg.as_str() != command_name)
        .filter(|arg| arg.as_str() == QUIET_FLAG)
        .count();
    if leading_quiet_count == 0 {
        return (command_args.to_vec(), false);
    }
    let mut remaining_to_drop = leading_quiet_count;
    let mut cleaned = Vec::with_capacity(command_args.len());
    for arg in command_args {
        if remaining_to_drop > 0 && arg == QUIET_FLAG {
            remaining_to_drop -= 1;
            continue;
        }
        cleaned.push(arg.clone());
    }
    (cleaned, true)
}

/// 普通命令（DisableFlagParsing）：`--help` 恒可用（不打开始日志）→ 剥离 `--quiet` → 开始日志 → 分派
fn plain_execute(
    spec: &'static CommandSpec,
    command_args: &[String],
    argv: &[String],
    hooks: &mut Hooks,
) -> Outcome {
    if args::has_flag(command_args, "--help") || args::has_flag(command_args, "-h") {
        return Outcome::raw(help::help_text(spec).into_bytes());
    }
    let (effective_args, quiet) = if spec.path == "ffmpeg" {
        strip_leading_quiet_before_command(argv, command_args, "ffmpeg")
    } else {
        strip_quiet_flag(command_args)
    };
    if !quiet && !SILENT_START_COMMANDS.contains(&spec.path) {
        // 统一开始日志：只记命令名、绝不记参数——参数可能含密码/密钥
        hooks.logf(format!(
            "{} {} 开始执行",
            help::APP_NAME,
            leaf_name(spec.path)
        ));
    }
    if quiet {
        let saved_log = std::mem::replace(&mut hooks.log, std::sync::Arc::new(|_| {}));
        let outcome = crate::tools::dispatch(spec.path, &effective_args, hooks);
        hooks.log = saved_log;
        return outcome;
    }
    crate::tools::dispatch(spec.path, &effective_args, hooks)
}

fn leaf_name(command_path: &str) -> &str {
    command_path.rsplit(' ').next().unwrap_or(command_path)
}

/// 根级旗标错误的输出：stderr = `Error: ...` + UsageString + 空行，exit 1
fn flag_error_outcome(message: &str, spec: &CommandSpec) -> Outcome {
    let stderr = format!("Error: {message}\n{}\n", help::usage_string(spec));
    Outcome {
        stdout: Vec::new(),
        stderr: stderr.into_bytes(),
        exit_code: 1,
    }
}

/// 进程被哪个信号终结（没有就是 0）
#[cfg(unix)]
pub(crate) fn signal_number(status: &std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.signal().unwrap_or(0)
}

#[cfg(not(unix))]
pub(crate) fn signal_number(_status: &std::process::ExitStatus) -> i32 {
    0
}
