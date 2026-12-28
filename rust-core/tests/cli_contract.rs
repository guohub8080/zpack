//! 契约层的端到端测试：不经二进制，直接调 `contract::run`，断言「CLI 会打印的字节」。

use rust_core::contract::{Hooks, LogLine, Outcome, run};

/// golden 帮助文本的目录（Go CLI 的实际输出）
fn golden(name: &str) -> String {
    let golden_path = format!(
        "{}/tests/golden/help/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&golden_path)
        .unwrap_or_else(|read_err| panic!("{golden_path}: {read_err}"))
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// 跑一条命令：过程日志收进向量（不写终端），标准输入由测试给定
fn run_with_stdin(args: &[&str], stdin: &[u8]) -> (Outcome, Vec<String>) {
    let stdin = stdin.to_vec();
    let log_sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = {
        let log_sink = std::sync::Arc::clone(&log_sink);
        std::sync::Arc::new(move |log_line: &LogLine| {
            log_sink
                .lock()
                .expect("日志锁")
                .push(log_line.message.clone())
        })
    };
    let mut hooks = Hooks {
        log,
        read_stdin: Box::new(move || Ok(stdin.clone())),
    };
    let outcome = run(&argv(args), &mut hooks);
    let logs = log_sink.lock().expect("日志锁").clone();
    (outcome, logs)
}

fn run_captured(args: &[&str]) -> (Outcome, Vec<String>) {
    run_with_stdin(args, b"")
}

fn stdout_text(outcome: &Outcome) -> String {
    String::from_utf8_lossy(&outcome.stdout).into_owned()
}

fn stderr_text(outcome: &Outcome) -> String {
    String::from_utf8_lossy(&outcome.stderr).into_owned()
}

/// 根命令的 UsageString（golden 里从 `Usage:` 起的部分）
fn root_usage() -> String {
    let root = golden("root");
    root[root.find("Usage:\n").expect("根帮助有 Usage 行")..].to_string()
}

/// 根 Usage 去掉 Flags 段（未知话题那一刻根命令还没挂上旗标）
fn root_usage_without_flags() -> String {
    let mut lines: Vec<String> = root_usage().lines().map(String::from).collect();
    let flags_at = lines
        .iter()
        .position(|line| line == "Flags:")
        .expect("根 Usage 有 Flags 段");
    let flags_end = lines[flags_at..]
        .iter()
        .position(|line| line.is_empty())
        .map_or(lines.len(), |offset| flags_at + offset + 1);
    lines.drain(flags_at..flags_end);
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[test]
fn root_help_and_no_args() {
    for args in [&["--help"][..], &["-h"][..], &[][..], &["--"][..]] {
        let (outcome, _) = run_captured(args);
        assert_eq!(outcome.exit_code, 0, "{args:?}");
        assert_eq!(stdout_text(&outcome), golden("root"), "{args:?}");
    }
}

/// `--help` / `-h` 在任意位置恒可用，且不打印「开始执行」日志；帮助中的 JSON 示例带 `data` 外层
#[test]
fn help_skips_start_log_and_shows_data_envelope() {
    let (outcome, logs) = run_captured(&["compress", "--output", "out.zip", "--help"]);
    assert!(logs.is_empty(), "查帮助不应打开始日志: {logs:?}");
    let compress_help = stdout_text(&outcome);
    assert_eq!(compress_help, golden("compress"));
    assert!(compress_help.contains(r#"{"is_success":true,"data":{"archive":"#));
    assert_eq!(outcome.exit_code, 0);

    let (outcome, logs) = run_captured(&["extract", "--help"]);
    assert!(logs.is_empty(), "查帮助不应打开始日志: {logs:?}");
    let extract_help = stdout_text(&outcome);
    assert_eq!(extract_help, golden("extract"));
    assert!(extract_help.contains(r#"{"is_success":true,"data":{"output":"#));
    assert_eq!(outcome.exit_code, 0);

    let (outcome, logs) = run_captured(&["pdf", "-h"]);
    assert!(logs.is_empty(), "查帮助不应打开始日志: {logs:?}");
    assert_eq!(stdout_text(&outcome), golden("pdf"));
}

#[test]
fn help_command() {
    let (outcome, logs) = run_captured(&["help"]);
    assert!(logs.is_empty(), "help 不应打开始日志: {logs:?}");
    assert_eq!(stdout_text(&outcome), golden("root"));

    // `--` 之后是位置参数：等价于 `help compress`
    let (outcome, logs) = run_captured(&["help", "--", "compress"]);
    assert!(logs.is_empty(), "help 不应打开始日志: {logs:?}");
    assert_eq!(stdout_text(&outcome), golden("compress"));

    // `help` 自己的 --help：打印 help 的帮助，不发开始日志
    let (outcome, logs) = run_captured(&["help", "--help"]);
    assert_eq!(logs, Vec::<String>::new());
    assert_eq!(stdout_text(&outcome), golden("help"));

    // 未知话题：stderr 报 unknown topic + 不带 Flags 段的根 Usage，exit 0
    let (outcome, logs) = run_captured(&["help", "foo", "--", "bar"]);
    assert!(logs.is_empty(), "help 不应打开始日志: {logs:?}");
    assert_eq!(outcome.exit_code, 0);
    assert!(stdout_text(&outcome).is_empty());
    assert_eq!(
        stderr_text(&outcome),
        format!(
            "Unknown help topic [`foo` `bar`]\n{}",
            root_usage_without_flags()
        )
    );
}

#[test]
fn unknown_command_and_suggestions() {
    let (outcome, _) = run_captured(&["frobnicate"]);
    assert_eq!(outcome.exit_code, 1);
    assert!(stdout_text(&outcome).is_empty());
    assert_eq!(
        stderr_text(&outcome),
        "Error: unknown command \"frobnicate\" for \"zpack\"\nRun 'zpack --help' for usage.\n"
    );

    // 建议列表：注册顺序；列表与下一行之间有一个空行；help 不参与建议
    let (outcome, _) = run_captured(&["lst"]);
    assert_eq!(
        stderr_text(&outcome),
        "Error: unknown command \"lst\" for \"zpack\"\n\nDid you mean this?\n\tlist\n\ttest\n\nRun 'zpack --help' for usage.\n"
    );
    let (outcome, _) = run_captured(&["hel"]);
    assert!(!stderr_text(&outcome).contains("Did you mean"));

    // 根级旗标在找命令的阶段吞掉后一个参数：`--help compress` 落到根命令
    let (outcome, _) = run_captured(&["--help", "compress"]);
    assert_eq!(stdout_text(&outcome), golden("root"));
}

/// 旗标报错全文 = `Error: …` + 根命令的 UsageString + 空行
#[test]
fn flag_errors_print_usage() {
    let (outcome, _) = run_captured(&["--foo"]);
    assert_eq!(outcome.exit_code, 1);
    assert!(stdout_text(&outcome).is_empty());
    assert_eq!(
        stderr_text(&outcome),
        format!("Error: unknown flag: --foo\n{}\n", root_usage())
    );

    let (outcome, _) = run_captured(&["-x"]);
    assert_eq!(
        stderr_text(&outcome),
        format!(
            "Error: unknown shorthand flag: 'x' in -x\n{}\n",
            root_usage()
        )
    );

    let (outcome, _) = run_captured(&["---x"]);
    assert_eq!(
        stderr_text(&outcome),
        format!("Error: bad flag syntax: ---x\n{}\n", root_usage())
    );

    let (outcome, _) = run_captured(&["--help=yes"]);
    assert_eq!(
        stderr_text(&outcome),
        format!(
            "Error: invalid argument \"yes\" for \"-h, --help\" flag: strconv.ParseBool: parsing \"yes\": invalid syntax\n{}\n",
            root_usage()
        )
    );
}

#[test]
fn version_line() {
    let (outcome, _) = run_captured(&["--version"]);
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(
        stdout_text(&outcome),
        format!("zpack version {}\n", rust_core::version())
    );
}

#[test]
fn migrated_commands_run_natively() {
    let (outcome, logs) = run_with_stdin(
        &["json", "get", "data.entries.1.name"],
        b"{\"data\":{\"entries\":[{\"name\":\"x\"},{\"name\":\"y\"}]}}",
    );
    assert!(logs.is_empty(), "json 管道子命令不应打开始日志: {logs:?}");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(stdout_text(&outcome), "y\n");

    let (outcome, logs) = run_with_stdin(&["json", "ok"], b"{\"is_success\":false}");
    assert!(logs.is_empty(), "json 管道子命令不应打开始日志: {logs:?}");
    assert_eq!(outcome.exit_code, 1);
    assert!(stdout_text(&outcome).is_empty());

    let (outcome, logs) = run_captured(&["base64", "encode", "hi"]);
    assert_eq!(logs, vec!["zpack base64 开始执行"]);
    assert_eq!(stdout_text(&outcome), "aGk=\n");

    let (outcome, _) = run_captured(&["hash", "/nonexistent-zpack-probe"]);
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        stdout_text(&outcome),
        "{\"is_success\":false,\"error_info\":\"路径不存在：/nonexistent-zpack-probe\"}\n"
    );

    // 文档全文 = 内嵌的 skill.md + 尾换行
    let (outcome, _) = run_captured(&["skill"]);
    let skill_document = include_str!("../src/tools/skill.md");
    assert_eq!(stdout_text(&outcome), format!("{skill_document}\n"));
}

/// 库形态下 stdout 可以是二进制字节（解码结果原样写出，不补换行）
#[test]
fn binary_stdout_passthrough() {
    let (outcome, _) = run_captured(&["base64", "decode", "AAECA/8A"]);
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.stdout, vec![0, 1, 2, 3, 255, 0]);
}

/// `--quiet` 放在子命令前或后均可：不吞后续子命令名，且彻底抑制开始日志与过程日志
#[test]
fn quiet_flag_suppresses_logs_and_works_in_any_position() {
    let sample = br#"{"is_success":true,"data":{"entries":[{"name":"x"},{"name":"y"}]}}"#;
    for args in [
        &["--quiet", "json", "get", "data.entries.1.name"][..],
        &["json", "--quiet", "get", "data.entries.1.name"][..],
        &["json", "get", "--quiet", "data.entries.1.name"][..],
        &["json", "get", "data.entries.1.name", "--quiet"][..],
    ] {
        let (outcome, logs) = run_with_stdin(args, sample);
        assert_eq!(outcome.exit_code, 0, "{args:?}: {}", stderr_text(&outcome));
        assert_eq!(stdout_text(&outcome), "y\n", "{args:?}");
        assert!(logs.is_empty(), "{args:?}: {logs:?}");
    }

    for args in [
        &["--quiet", "base64", "encode", "hi"][..],
        &["base64", "encode", "hi", "--quiet"][..],
    ] {
        let (outcome, logs) = run_captured(args);
        assert_eq!(outcome.exit_code, 0, "{args:?}: {}", stderr_text(&outcome));
        assert_eq!(stdout_text(&outcome), "aGk=\n", "{args:?}");
        assert!(logs.is_empty(), "{args:?}: {logs:?}");
    }

    let (outcome, logs) = run_captured(&["--quiet", "--version"]);
    assert_eq!(outcome.exit_code, 0);
    assert!(logs.is_empty());
    assert_eq!(
        stdout_text(&outcome),
        format!("zpack version {}\n", rust_core::version())
    );

    let (outcome, logs) = run_captured(&["--quiet", "--help"]);
    assert_eq!(outcome.exit_code, 0);
    assert!(logs.is_empty());
    assert_eq!(stdout_text(&outcome), golden("root"));
}

/// 扩展顶层命令（ebook / font / qr / rename / subtitle / suggest）均已升格进主命令目录：
/// `zpack --help`、`zpack help <cmd>`、`__complete` 与拼写建议全链路可见
#[test]
fn promoted_commands_appear_in_help_completion_and_suggestions() {
    let (root_help, _) = run_captured(&["--help"]);
    let root_text = stdout_text(&root_help);
    for cmd in ["ebook", "font", "qr", "rename", "subtitle", "suggest"] {
        assert!(
            root_text.contains(&format!("\n  {cmd} ")),
            "root --help 缺少 {cmd}"
        );
        let (sub_help, logs) = run_captured(&["help", cmd]);
        assert_eq!(sub_help.exit_code, 0, "help {cmd}");
        assert!(logs.is_empty(), "help {cmd} 不应打日志");
        assert_eq!(stdout_text(&sub_help), golden(cmd), "help {cmd}");
    }

    let (comp, _) = run_captured(&["__complete", "su"]);
    let comp_out = stdout_text(&comp);
    assert!(comp_out.contains("subtitle\t"), "{comp_out}");
    assert!(comp_out.contains("suggest\t"), "{comp_out}");

    let (typo, _) = run_captured(&["sugest"]);
    assert_eq!(typo.exit_code, 1);
    assert!(
        stderr_text(&typo).contains("\tsuggest\n"),
        "{}",
        stderr_text(&typo)
    );
}
