//! `zpack completion <shell>`（四种 shell 的补全脚本）与隐藏命令 `__complete` / `__completeNoDesc`
//! （补全脚本运行时回来要补全项）——cobra v1.10.2 自带行为的移植，输出对齐 Go CLI 的实测结果。
//!
//! 脚本是 cobra 按程序名生成的模板（github.com/spf13/cobra，Apache-2.0），与 Go CLI 的输出逐字节一致，
//! 原样存放在 `completion_scripts/`（`include_str!` 内嵌，单文件分发）。`--no-descriptions` 只让脚本里的
//! 一行不同：回调的命令从 `__complete` 换成 `__completeNoDesc`。
//!
//! 动态补全照 cobra `getCompletions` 的分叉走——原码在本机 Go 模块缓存的 cobra@v1.10.2/completions.go，
//! 改这里之前对着它看（分叉顺序与「什么时候调命令自己的补全函数」都有讲究）。补全看得到的旗标 = 此刻
//! 已登记的：cobra 管的命令（根 / help / completion 及各 shell）有 `--help`（根命令还有 `--version`）；
//! zpack 自己的命令关了旗标解析、旗标要到运行时才登记——补全时一个都看不到。所以只有 cobra 管的
//! 命令列得出旗标；其余命令是「要补的词以 `-` 开头就不给文件补全、其余交给文件补全」。

use super::catalog::CommandSpec;
use super::help;
use super::{
    BoolFlag, Hooks, Outcome, args_minus_first_x, cobra_find, parse_bool_flags,
    strip_flags_for_find,
};

/// 四种 shell
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    PowerShell,
}

/// 脚本模板：cobra v1.10.2 为 zpack 生成的补全脚本
const BASH_SCRIPT: &str = include_str!("completion_scripts/bash.sh");
const ZSH_SCRIPT: &str = include_str!("completion_scripts/zsh.sh");
const FISH_SCRIPT: &str = include_str!("completion_scripts/fish.fish");
const POWERSHELL_SCRIPT: &str = include_str!("completion_scripts/powershell.ps1");

/// 脚本里回调本程序所用的命令；`--no-descriptions` 把它换成 `__completeNoDesc`（同一行，前后各一个空格）
const REQUEST_COMMAND: &str = " __complete ";
const NO_DESC_REQUEST_COMMAND: &str = " __completeNoDesc ";

/// 补全脚本的两种回调命令（`__completeNoDesc` 是 `__complete` 的别名）
pub(crate) const REQUEST_COMMAND_NAMES: [&str; 2] = ["__complete", "__completeNoDesc"];

/// cobra 的隐藏命令 `__complete` 在命令树上的样子：只有 `--help`（执行它的时候挂上的），没有子命令。
/// 它只在补全请求执行期间才挂在树上——所以 `zpack help __complete` 找不到它，
/// 而 `zpack __complete __complete …` 找得到
static REQUEST_COMMAND_SPEC: CommandSpec = CommandSpec {
    path: "__complete",
    short: "",
    long: None,
    usage_line: "zpack __complete [command-line]",
    flag_lines: &[r#"  -h, --help   help for __complete"#],
};

/// `__complete` 不带参数时 cobra 打印的报错与用法（Args: MinimumNArgs(1)；这一步在开始日志之前）
const REQUEST_COMMAND_USAGE: &str = "Error: requires at least 1 arg(s), only received 0\nUsage:\n  zpack __complete [command-line]\n\nAliases:\n  __complete, __completeNoDesc\n\nFlags:\n  -h, --help   help for __complete\n\n";

/// 环境变量：关掉补全说明（cobra 的 `<程序名大写>_COMPLETION_DESCRIPTIONS`，取布尔值）
const DESCRIPTIONS_ENV: &str = "ZPACK_COMPLETION_DESCRIPTIONS";
/// 上面的变量为空时，退到 cobra 给所有程序共用的那一个
const GLOBAL_DESCRIPTIONS_ENV: &str = "COBRA_COMPLETION_DESCRIPTIONS";

/// cobra 的补全指令：输出最后一行 `:<数值>`，告诉 shell 拿到候选之外还做不做文件补全
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Directive {
    /// 0：候选之外交给 shell 的文件补全
    Default,
    /// 4：不做文件补全
    NoFileComp,
}

impl Directive {
    fn code(self) -> i32 {
        match self {
            Directive::Default => 0,
            Directive::NoFileComp => 4,
        }
    }

    /// cobra 在 stderr 上报出的名字
    fn name(self) -> &'static str {
        match self {
            Directive::Default => "ShellCompDirectiveDefault",
            Directive::NoFileComp => "ShellCompDirectiveNoFileComp",
        }
    }
}

impl CompletionShell {
    /// 按 `completion` 的子命令名认 shell
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "bash" => Some(CompletionShell::Bash),
            "zsh" => Some(CompletionShell::Zsh),
            "fish" => Some(CompletionShell::Fish),
            "powershell" => Some(CompletionShell::PowerShell),
            _ => None,
        }
    }

    fn script(self) -> &'static str {
        match self {
            CompletionShell::Bash => BASH_SCRIPT,
            CompletionShell::Zsh => ZSH_SCRIPT,
            CompletionShell::Fish => FISH_SCRIPT,
            CompletionShell::PowerShell => POWERSHELL_SCRIPT,
        }
    }
}

/// `zpack completion <shell>` 的脚本：`include_descriptions` = 没带 `--no-descriptions`
pub(crate) fn completion_script(shell: CompletionShell, include_descriptions: bool) -> String {
    let script = shell.script();
    if include_descriptions {
        return script.to_string();
    }
    let mut without_descriptions =
        String::with_capacity(script.len() + NO_DESC_REQUEST_COMMAND.len());
    for line in script.split_inclusive('\n') {
        if line.contains(REQUEST_COMMAND) {
            without_descriptions.push_str(&line.replacen(
                REQUEST_COMMAND,
                NO_DESC_REQUEST_COMMAND,
                1,
            ));
        } else {
            without_descriptions.push_str(line);
        }
    }
    without_descriptions
}

/// 一轮补全请求的结果：候选（`名字\t说明`）、指令、要打到 stderr 的错误行
struct Completions {
    choices: Vec<String>,
    directive: Directive,
    error: Option<String>,
    /// 命令查找命中了 `__complete` 自己时，用的是它的哪个名字（见 [`find_command`]）
    called_as: Option<&'static str>,
}

impl Completions {
    fn new(choices: Vec<String>, directive: Directive) -> Self {
        Self {
            choices,
            directive,
            error: None,
            called_as: None,
        }
    }

    /// 出错：没有候选、交给文件补全，错误行照 cobra 的原样报
    fn failed(error: String) -> Self {
        Self {
            choices: Vec::new(),
            directive: Directive::Default,
            error: Some(error),
            called_as: None,
        }
    }
}

/// `zpack __complete <命令行…>` / `zpack __completeNoDesc <命令行…>`：最后一个参数是用户没打完的词。
/// 候选与指令打 stdout（补全脚本读），提示打 stderr（补全脚本忽略）
pub(crate) fn complete_execute(
    no_descriptions: bool,
    args: &[String],
    hooks: &mut Hooks,
) -> Outcome {
    if args.is_empty() {
        return Outcome {
            stdout: Vec::new(),
            stderr: REQUEST_COMMAND_USAGE.as_bytes().to_vec(),
            exit_code: 1,
        };
    }
    hooks.logf(format!("{} __complete 开始执行", help::APP_NAME));
    let completions = get_completions(args);
    // 去不去说明看「`__complete` 是被哪个名字调用的」——命令查找落回它自己时这个名字会被改写
    let called_without_descriptions = completions.called_as == Some(REQUEST_COMMAND_NAMES[1]);
    let no_descriptions = (called_without_descriptions
        || completions.called_as.is_none() && no_descriptions)
        || descriptions_disabled_by_env();
    let mut stdout = String::new();
    for choice in &completions.choices {
        let mut choice_text = choice.as_str();
        if no_descriptions {
            // 说明在制表符后面
            choice_text = choice_text.split('\t').next().unwrap_or("");
        }
        // 说明里可能换行：只留第一行（否则 shell 脚本会把后几行当成别的候选）
        choice_text = choice_text.split('\n').next().unwrap_or("");
        stdout.push_str(choice_text.trim());
        stdout.push('\n');
    }
    stdout.push_str(&format!(":{}\n", completions.directive.code()));
    let mut stderr = String::new();
    if let Some(error) = &completions.error {
        stderr.push_str(&format!("[Debug] [Error] {error}\n"));
    }
    stderr.push_str(&format!(
        "Completion ended with directive: {}\n",
        completions.directive.name()
    ));
    Outcome {
        stdout: stdout.into_bytes(),
        stderr: stderr.into_bytes(),
        exit_code: 0,
    }
}

/// 环境变量关掉了补全说明（两个变量名依次看，取第一个非空的；不是合法布尔值就不算）
fn descriptions_disabled_by_env() -> bool {
    let mut value_text = std::env::var(DESCRIPTIONS_ENV).unwrap_or_default();
    if value_text.is_empty() {
        value_text = std::env::var(GLOBAL_DESCRIPTIONS_ENV).unwrap_or_default();
    }
    super::parse_bool_value(&value_text).is_some_and(|do_descriptions| !do_descriptions)
}

/// cobra 管的命令（没关旗标解析）：补全解析得到它们的旗标
fn flag_parsing_enabled(spec: &CommandSpec) -> bool {
    matches!(
        spec.path,
        "" | "help"
            | "completion"
            | "completion bash"
            | "completion zsh"
            | "completion fish"
            | "completion powershell"
    )
}

/// 命令名（路径的最后一个词；根命令就是程序名）
fn command_name(spec: &CommandSpec) -> &str {
    spec.path
        .rsplit(' ')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(help::APP_NAME)
}

/// cobra 管的命令上登记的旗标
#[derive(Debug, Clone)]
struct Flag {
    name: &'static str,
    /// 短旗标字符；None = 只有长形态
    shorthand: Option<char>,
    usage: String,
}

/// 从命令目录的 Flags 区排版行读出旗标（名字 / 短形态 / 说明）——说明文案只在目录里维护一份。
/// 只用在补全看得到旗标的命令上，它们的旗标全是布尔、没有取值占位
fn command_flags(spec: &CommandSpec) -> Vec<Flag> {
    spec.flag_lines
        .iter()
        .filter_map(|line| parse_flag_line(line))
        .collect()
}

/// 排版行形如 `  -h, --help   help for zpack` 或 `      --no-descriptions   disable completion descriptions`
fn parse_flag_line(line: &'static str) -> Option<Flag> {
    let rest = line.trim_start();
    let (shorthand, rest) = match if rest.starts_with("--") {
        None
    } else {
        rest.strip_prefix('-')
    } {
        Some(after_dash) => {
            let shorthand = after_dash.chars().next()?;
            let rest = after_dash.get(shorthand.len_utf8()..)?.strip_prefix(", ")?;
            (Some(shorthand), rest)
        }
        None => (None, rest),
    };
    let rest = rest.strip_prefix("--")?;
    let (name, usage) = match rest.find(char::is_whitespace) {
        Some(space_idx) => (&rest[..space_idx], rest[space_idx..].trim_start()),
        None => (rest, ""),
    };
    Some(Flag {
        name,
        shorthand,
        usage: usage.to_string(),
    })
}

/// 补全请求落到的命令，加上 cobra 在这一刻看得到的它的旗标与它自己的补全函数
struct Target {
    spec: &'static CommandSpec,
    /// 此刻已登记的旗标
    flags: Vec<Flag>,
    /// cobra 调它时剩下的参数（还没解析旗标）
    final_args: Vec<String>,
    /// 命令自己登记的补全函数（cobra 的 ValidArgsFunction）
    completion_fn: CompletionFn,
    /// 命令查找命中的是 `__complete` 的哪个名字；命中的是别的命令就是 None
    called_as: Option<&'static str>,
}

/// 命令自己的补全函数（cobra 的 ValidArgsFunction）；zpack 自己的命令都没有登记
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionFn {
    /// 没有登记
    None,
    /// completion 与各 shell 子命令：只给「不做文件补全」
    NoFile,
    /// help：补它要解释的那个命令的子命令
    HelpTopics,
}

/// 补全请求期间的命令查找（cobra 的 Find）：除了命令目录里的命令，隐藏命令 `__complete` 也在树上。
/// 它没有子命令，其后的参数都是它的位置参数
fn find_command(argv: &[String]) -> Result<(&'static CommandSpec, Vec<String>), String> {
    if let Some(request_name) = matched_request_name(argv) {
        return Ok((
            &REQUEST_COMMAND_SPEC,
            args_minus_first_x(argv, request_name),
        ));
    }
    cobra_find(argv)
}

/// `argv` 的第一个位置参数是 `__complete` / `__completeNoDesc` 时给出这个名字。
/// cobra 的 Find 命中一个命令会记下「它是被这个名字调用的」，而正在执行的就是 `__complete` 自己——
/// 所以 `zpack __completeNoDesc __complete …` 之后它被当成 `__complete` 调用的，候选照样带说明；
/// 反过来 `zpack __complete __completeNoDesc …` 的候选不带说明
fn matched_request_name(argv: &[String]) -> Option<&'static str> {
    let first_positional = strip_flags_for_find(argv).into_iter().next()?;
    REQUEST_COMMAND_NAMES
        .into_iter()
        .find(|request_name| *request_name == first_positional)
}

fn find_target(argv: &[String]) -> Result<Target, String> {
    let (spec, final_args) = find_command(argv)?;
    let called_as = matched_request_name(argv);
    // 关了旗标解析的命令，旗标要到运行时才登记——补全时看不到；例外是 `__complete` 自己：
    // 它正是此刻在执行的那个命令，help 旗标已经挂上
    let flags = if flag_parsing_enabled(spec) || std::ptr::eq(spec, &REQUEST_COMMAND_SPEC) {
        command_flags(spec)
    } else {
        Vec::new()
    };
    let completion_fn = match spec.path {
        "help" => CompletionFn::HelpTopics,
        "completion"
        | "completion bash"
        | "completion zsh"
        | "completion fish"
        | "completion powershell" => CompletionFn::NoFile,
        _ => CompletionFn::None,
    };
    Ok(Target {
        spec,
        flags,
        final_args,
        completion_fn,
        called_as,
    })
}

/// cobra `findFlag`：单个字符按短旗标查，其余只按长名字查
fn find_flag<'a>(flags: &'a [Flag], name: &str) -> Option<&'a Flag> {
    if name.len() == 1 {
        let shorthand = name.chars().next()?;
        return flags
            .iter()
            .find(|flag_def| flag_def.shorthand == Some(shorthand));
    }
    flags.iter().find(|flag_def| flag_def.name == name)
}

/// 候选带说明（`名字\t说明`；没有说明就只有名字）
fn with_description(name: &str, description: &str) -> String {
    if description.is_empty() {
        name.to_string()
    } else {
        format!("{name}\t{description}")
    }
}

/// 旗标名的候选：长形态在前，短形态在后（各看是否以要补的词开头）
fn flag_name_completions(flag: &Flag, to_complete: &str) -> Vec<String> {
    let mut completions = Vec::new();
    let long_form = format!("--{}", flag.name);
    if long_form.starts_with(to_complete) {
        completions.push(with_description(&long_form, &flag.usage));
    }
    if let Some(shorthand) = flag.shorthand {
        let short_form = format!("-{shorthand}");
        if short_form.starts_with(to_complete) {
            completions.push(with_description(&short_form, &flag.usage));
        }
    }
    completions
}

/// pflag 的 isFlagArg：`--x` 或 `-x`（单个 `-` 与 `--` 都不算）
fn is_flag_arg(arg: &str) -> bool {
    arg.len() >= 3 && arg.starts_with("--")
        || arg.len() >= 2 && arg.starts_with('-') && !arg[1..].starts_with('-')
}

/// 最后一个字符（cobra 取连写短旗标里紧跟着要补的那个字母）
fn last_letter(text: &str) -> String {
    text.chars()
        .next_back()
        .map(String::from)
        .unwrap_or_default()
}

/// cobra `getCompletions` 的移植：`args` 是 `__complete` 之后的全部参数，最后一个是没打完的词
fn get_completions(args: &[String]) -> Completions {
    let Some(to_complete) = args.last() else {
        return Completions::new(Vec::new(), Directive::Default);
    };
    let trimmed_args = &args[..args.len() - 1];
    let Ok(target) = find_target(trimmed_args) else {
        return Completions::failed(format!(
            "unable to find a command for arguments: [{}]",
            trimmed_args.join(" ")
        ));
    };
    let mut completions = complete_for_target(&target, to_complete);
    completions.called_as = target.called_as;
    completions
}

fn complete_for_target(target: &Target, to_complete: &str) -> Completions {
    let spec = target.spec;
    let parsing_enabled = flag_parsing_enabled(spec);
    let original_args = target.final_args.clone();

    // checkIfFlagCompletion：看是不是在补某个旗标的取值
    let mut flag: Option<Flag> = None;
    let mut final_args = original_args.clone();
    let mut to_complete_text = to_complete;
    let mut flag_error: Option<String> = None;
    if parsing_enabled {
        // 要补的词以 `-` 开头才算旗标：带了 `=` 是在补旗标的取值，没带是在补旗标的名字
        let equal_idx = to_complete_text
            .starts_with('-')
            .then(|| to_complete_text.find('='))
            .flatten();
        let completing_flag_name = to_complete_text.starts_with('-') && equal_idx.is_none();
        let mut flag_name = String::new();
        let mut flag_with_equal = false;
        if let Some(equal_idx) = equal_idx {
            let head = &to_complete_text[..equal_idx];
            flag_name = match head.strip_prefix("--") {
                Some(long_name) => long_name.to_string(),
                // 短形态可能连写（`-asd=x`）：取紧贴 `=` 的那个字母
                None => last_letter(head),
            };
            to_complete_text = &to_complete_text[equal_idx + 1..];
            flag_with_equal = true;
        }
        // 前一个参数是不带取值的旗标（`--名字 没打完的值`）：两个词的写法
        if !completing_flag_name
            && flag_name.is_empty()
            && let Some(previous) = final_args.last()
            && is_flag_arg(previous)
            && !previous.contains('=')
        {
            flag_name = match previous.strip_prefix("--") {
                Some(long_name) => long_name.to_string(),
                // 短形态可能连写（`-asd`）：取最后一个字母
                None => last_letter(previous),
            };
            // 这个旗标还没写完：先摘掉，免得按「缺取值」报错
            final_args.pop();
        }
        if !flag_name.is_empty() {
            match find_flag(&target.flags, &flag_name) {
                None => {
                    flag_error = Some(format!(
                        "Subcommand '{}' does not support flag '{}'",
                        command_name(spec),
                        flag_name
                    ));
                    final_args = original_args.clone();
                    to_complete_text = to_complete;
                }
                // `--名字=`：在补这个旗标的取值
                Some(found) if flag_with_equal => flag = Some(found.clone()),
                // 两词写法：这些命令上的旗标全是布尔、后面没有取值——不是在补旗标的值
                Some(_) => final_args = original_args.clone(),
            }
        }
    }

    // 命令行上出现过 `--` 就不再补旗标。cobra 靠「解析时补一个 `--` 再数参数」判断；
    // 关了旗标解析的命令不解析、数出来恒为 0——`--` 关不掉它们的旗标补全
    let flag_completion = !parsing_enabled || !final_args.iter().any(|arg| arg == "--");
    let parsed = if parsing_enabled {
        let bool_defs: Vec<BoolFlag> = target
            .flags
            .iter()
            .map(|flag_def| BoolFlag {
                name: flag_def.name,
                shorthand: flag_def.shorthand,
            })
            .collect();
        match parse_bool_flags(&final_args, &bool_defs) {
            Ok(parsed) => Some(parsed),
            Err(parse_error) => {
                return Completions::failed(format!(
                    "Error while parsing flags from args [{}]: {parse_error}",
                    final_args.join(" ")
                ));
            }
        }
    } else {
        None
    };
    if flag_completion && let Some(flag_error) = flag_error {
        return Completions::failed(flag_error);
    }
    // `--help` / `--version` 已经在命令行上：不再给候选
    if let Some(parsed) = &parsed
        && (parsed.changed("help") || (spec.path.is_empty() && parsed.changed("version")))
    {
        return Completions::new(Vec::new(), Directive::NoFileComp);
    }
    // 关了旗标解析的命令，参数原样留着（含旗标与 `--`）
    let positional_args = parsed
        .as_ref()
        .map(|parsed| &parsed.positionals)
        .unwrap_or(&final_args);

    let mut choices = Vec::new();
    let mut directive;
    let completing_flag_name = flag.is_none()
        && !to_complete_text.is_empty()
        && to_complete_text.starts_with('-')
        && !to_complete_text.contains('=')
        && flag_completion;
    if completing_flag_name {
        // 已经写过的旗标不再建议
        for flag_def in &target.flags {
            if parsed
                .as_ref()
                .is_some_and(|parsed| parsed.changed(flag_def.name))
            {
                continue;
            }
            choices.extend(flag_name_completions(flag_def, to_complete_text));
        }
        directive = Directive::NoFileComp;
        // 关了旗标解析的命令可能还有自己登记的补全函数：往下走
        if parsing_enabled {
            return Completions::new(choices, directive);
        }
    } else {
        directive = Directive::Default;
        if flag.is_none() {
            // 命令行上已经有本命令的旗标时不再列子命令
            let found_local_flag = parsed.as_ref().is_some_and(|parsed| {
                target
                    .flags
                    .iter()
                    .any(|flag_def| parsed.changed(flag_def.name))
            });
            if positional_args.is_empty() && !found_local_flag {
                for sub_spec in help::children(spec.path) {
                    let name = command_name(sub_spec);
                    if name.starts_with(to_complete_text) {
                        choices.push(with_description(name, sub_spec.short));
                    }
                    directive = Directive::NoFileComp;
                }
            }
        }
    }

    // 命令自己的补全函数：真在补某个旗标的取值时不调（那时轮到旗标自己的补全函数，这里没登记）
    if flag.is_none() || !flag_completion {
        match target.completion_fn {
            CompletionFn::None => {}
            CompletionFn::NoFile => directive = Directive::NoFileComp,
            CompletionFn::HelpTopics => {
                directive = Directive::NoFileComp;
                // 补它要解释的那个命令的子命令；话题找不到就只给指令
                if let Ok((topic, _)) = find_command(positional_args) {
                    for sub_spec in help::children(topic.path) {
                        let name = command_name(sub_spec);
                        if name.starts_with(to_complete_text) {
                            choices.push(with_description(name, sub_spec.short));
                        }
                    }
                }
            }
        }
    }
    Completions::new(choices, directive)
}

/// `zpack completion <shell>`：按子命令名认 shell
pub(crate) fn shell_of(spec: &CommandSpec) -> Option<CompletionShell> {
    CompletionShell::from_name(command_name(spec))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--no-descriptions` 只改脚本里回调命令的那一行
    #[test]
    fn no_descriptions_changes_only_the_request_command() {
        for shell in [
            CompletionShell::Bash,
            CompletionShell::Zsh,
            CompletionShell::Fish,
            CompletionShell::PowerShell,
        ] {
            let with = shell.script();
            let without = completion_script(shell, false);
            assert_eq!(completion_script(shell, true), with);
            let with_lines: Vec<&str> = with.split_inclusive('\n').collect();
            let without_lines: Vec<&str> = without.split_inclusive('\n').collect();
            assert_eq!(with_lines.len(), without_lines.len());
            let changed: Vec<usize> = (0..with_lines.len())
                .filter(|line_idx| with_lines[*line_idx] != without_lines[*line_idx])
                .collect();
            assert_eq!(changed.len(), 1, "{shell:?}");
            let changed_idx = changed[0];
            assert!(with_lines[changed_idx].contains(REQUEST_COMMAND));
            assert!(
                without_lines[changed_idx].contains(NO_DESC_REQUEST_COMMAND)
                    && !without_lines[changed_idx].contains(REQUEST_COMMAND)
            );
            assert_eq!(with.len() + 6, without.len());
        }
    }

    /// 旗标读自命令目录：名字、短形态、说明都对得上排版行
    #[test]
    fn flags_are_read_from_the_catalog() {
        let root = help::find("").expect("根命令必在目录里");
        let described = |flags: &[Flag]| -> Vec<(String, Option<char>, String)> {
            flags
                .iter()
                .map(|flag| (flag.name.to_string(), flag.shorthand, flag.usage.clone()))
                .collect()
        };
        assert_eq!(
            vec![
                ("help".to_string(), Some('h'), "help for zpack".to_string()),
                (
                    "quiet".to_string(),
                    None,
                    "静默模式（抑制过程日志）".to_string()
                ),
                (
                    "version".to_string(),
                    Some('v'),
                    "version for zpack".to_string()
                ),
            ],
            described(&command_flags(root))
        );
        let bash = help::find("completion bash").expect("completion bash 必在目录里");
        assert_eq!(
            vec![
                ("help".to_string(), Some('h'), "help for bash".to_string()),
                (
                    "no-descriptions".to_string(),
                    None,
                    "disable completion descriptions".to_string()
                ),
            ],
            described(&command_flags(bash))
        );
    }

    fn complete(args: &[&str]) -> (Vec<String>, Directive, Option<String>) {
        let completions =
            get_completions(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
        (
            completions.choices,
            completions.directive,
            completions.error,
        )
    }

    /// 关了旗标解析的命令：`-` 开头不给文件补全，其余交给文件补全；没有任何候选
    #[test]
    fn own_commands_only_choose_the_directive() {
        assert_eq!(
            complete(&["compress", ""]),
            (vec![], Directive::Default, None)
        );
        assert_eq!(
            complete(&["compress", "--"]),
            (vec![], Directive::NoFileComp, None)
        );
        assert_eq!(
            complete(&["media", "convert", "-"]),
            (vec![], Directive::NoFileComp, None)
        );
        assert_eq!(
            complete(&["ffmpeg", "--output", ""]),
            (vec![], Directive::Default, None)
        );
        // 这些命令从不解析参数：命令行上有 `--` 也照样补旗标名（只是没有旗标可列）
        assert_eq!(
            complete(&["compress", "--", "-"]),
            (vec![], Directive::NoFileComp, None)
        );
    }

    /// 隐藏命令 `__complete` 在补全请求期间也在命令树上：能找到它、补得出它的 help 旗标
    #[test]
    fn request_command_is_a_command_during_completion() {
        for request_name in REQUEST_COMMAND_NAMES {
            assert_eq!(
                complete(&[request_name, ""]),
                (vec![], Directive::Default, None)
            );
            assert_eq!(
                complete(&[request_name, "-"]),
                (
                    vec![
                        "--help\thelp for __complete".to_string(),
                        "-h\thelp for __complete".to_string(),
                    ],
                    Directive::NoFileComp,
                    None
                )
            );
        }
        // 它关了旗标解析：不带取值的旗标写法不进「补旗标的值」，`--` 也关不掉旗标名补全
        assert_eq!(
            complete(&["__complete", "--help", ""]),
            (vec![], Directive::Default, None)
        );
        assert_eq!(
            complete(&["__complete", "-h="]),
            (vec![], Directive::Default, None)
        );
        assert_eq!(
            complete(&["__complete", "--", "-"]).0,
            vec![
                "--help\thelp for __complete".to_string(),
                "-h\thelp for __complete".to_string(),
            ]
        );
    }

    /// cobra 的怪癖：命令查找落回 `__complete` 自己时，记下「它是被这个名字调用的」——
    /// 外层据此决定去不去说明（所以 `__completeNoDesc __complete …` 的候选照样带说明）
    #[test]
    fn request_command_lookup_rewrites_the_called_name() {
        let called_as = |args: &[&str]| {
            get_completions(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).called_as
        };
        assert_eq!(called_as(&["__complete", "-"]), Some("__complete"));
        assert_eq!(
            called_as(&["__completeNoDesc", "-"]),
            Some("__completeNoDesc")
        );
        // 命中的是别的命令：不改写
        assert_eq!(called_as(&["completion", "-"]), None);
        assert_eq!(called_as(&["nosuch", ""]), None);
        // help 的补全函数里那次查找不算（改的是别的命令的记录，或者根本没候选可输出）
        assert_eq!(called_as(&["help", "__complete", ""]), None);
    }

    /// cobra 管的命令：列子命令与旗标，写过的旗标不再建议
    #[test]
    fn cobra_commands_list_subcommands_and_flags() {
        // 以 c 开头的命令，按名称排序，各带简述
        let (root_choices, directive, _) = complete(&["c"]);
        assert_eq!(directive, Directive::NoFileComp);
        assert_eq!(
            root_choices,
            vec![
                described_root("completion"),
                described_root("compress"),
                described_root("convert"),
                described_root("crypto"),
            ]
        );
        assert_eq!(
            complete(&["-"]).0,
            vec![
                "--help\thelp for zpack".to_string(),
                "-h\thelp for zpack".to_string(),
                "--quiet\t静默模式（抑制过程日志）".to_string(),
                "--version\tversion for zpack".to_string(),
                "-v\tversion for zpack".to_string(),
            ]
        );
        assert_eq!(
            complete(&["--v"]).0,
            vec!["--version\tversion for zpack".to_string()]
        );
        assert_eq!(
            complete(&["completion", ""]).0,
            vec![
                "bash\tGenerate the autocompletion script for bash".to_string(),
                "fish\tGenerate the autocompletion script for fish".to_string(),
                "powershell\tGenerate the autocompletion script for powershell".to_string(),
                "zsh\tGenerate the autocompletion script for zsh".to_string(),
            ]
        );
        assert_eq!(
            complete(&["completion", "bash", "--"]).0,
            vec![
                "--help\thelp for bash".to_string(),
                "--no-descriptions\tdisable completion descriptions".to_string(),
            ]
        );
        assert_eq!(
            complete(&["completion", "bash", "--no-descriptions", "--"]).0,
            vec!["--help\thelp for bash".to_string()]
        );
        assert_eq!(complete(&["completion", ""]).1, Directive::NoFileComp);
        assert_eq!(complete(&["completion", "x", ""]).1, Directive::NoFileComp);
        assert_eq!(
            complete(&["completion", "bash", ""]).1,
            Directive::NoFileComp
        );
        assert_eq!(
            complete(&["help", "he"]).0,
            vec!["help\tHelp about any command".to_string()]
        );
        assert_eq!(complete(&["help", "compress", ""]).1, Directive::NoFileComp);
    }

    /// 出错路径：不认识的命令、不认识的旗标
    #[test]
    fn errors_are_reported_like_cobra() {
        assert_eq!(
            complete(&["nosuch", ""]).2.as_deref(),
            Some("unable to find a command for arguments: [nosuch]")
        );
        assert_eq!(
            complete(&["--bad=1"]).2.as_deref(),
            Some("Subcommand 'zpack' does not support flag 'bad'")
        );
        assert_eq!(
            complete(&["completion", "--bad=1"]).2.as_deref(),
            Some("Subcommand 'completion' does not support flag 'bad'")
        );
        assert_eq!(
            complete(&["completion", "--bad", "x", ""]).2.as_deref(),
            Some("Error while parsing flags from args [--bad x]: unknown flag: --bad")
        );
        // `--help` / `--version` 在命令行上：不给候选
        assert_eq!(
            complete(&["--help", "--"]),
            (vec![], Directive::NoFileComp, None)
        );
        assert_eq!(
            complete(&["--version", ""]),
            (vec![], Directive::NoFileComp, None)
        );
    }

    /// 连写短旗标：`=` 前面那个字母才是要补取值的旗标
    #[test]
    fn shorthand_run_before_equal_takes_the_last_letter() {
        assert_eq!(
            complete(&["-hd=x"]).2.as_deref(),
            Some("Subcommand 'zpack' does not support flag 'd'")
        );
        // `-vh=x`：在补 help 旗标的取值，没有登记旗标的补全函数——什么都不给
        assert_eq!(complete(&["-vh=x"]), (vec![], Directive::Default, None));
    }

    /// 在补旗标的取值、但命令行上已经有 `--`：旗标补全关掉了，轮到命令自己的补全函数
    #[test]
    fn double_dash_hands_over_to_the_command_function() {
        // help：列出根命令的子命令
        let (choices, directive, _) = complete(&["help", "--", "-h="]);
        assert_eq!(directive, Directive::NoFileComp);
        assert_eq!(choices.first(), Some(&described_root("audio")));
        // completion 族：只给「不做文件补全」
        for path in ["completion", "completion bash"] {
            assert_eq!(
                complete(&[path, "--", "-h="]),
                (vec![], Directive::NoFileComp, None)
            );
        }
        // `--` 之后不补旗标名：剩下的是命令自己的补全函数给的
        assert_eq!(
            complete(&["completion", "--", "--help=x"]).1,
            Directive::NoFileComp
        );
        // 不认的旗标在 `--` 之后不报错
        assert_eq!(
            complete(&["completion", "--", "--bad=1"]),
            (vec![], Directive::NoFileComp, None)
        );
    }

    fn described_root(path: &str) -> String {
        let sub_spec = help::find(path).expect("命令必在目录里");
        format!("{}\t{}", sub_spec.path, sub_spec.short)
    }

    /// isFlagArg：`--x` 与 `-x` 算旗标，单个 `-` 与 `--` 都不算
    #[test]
    fn flag_argument_detection() {
        assert!(is_flag_arg("--help"));
        assert!(is_flag_arg("-h"));
        assert!(!is_flag_arg("-"));
        assert!(!is_flag_arg("--"));
        assert!(!is_flag_arg("x"));
    }
}
