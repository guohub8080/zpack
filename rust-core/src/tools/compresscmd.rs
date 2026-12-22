//! compress 的 CLI 面：`cli/commands.go` 的 `runCompress` / `parseCompressArgs` 与
//! `golang-core/engine/archive.go` 的 `Compress` 的移植：解析 argv → 补缺省值、按固定顺序校验
//! （文案即对外 `error_info`）→ 调引擎 → 输出契约。
//!
//! 比 Go 多做的：`.tar.bz2` / `.tbz2` 写得出来（Go 认这两个扩展名，但纯 Go 没有成熟的 bzip2
//! 编码器，只报「暂不支持」）；输出扩展名是只读格式（rar / cab / wim / 单流压缩等）时点名拒绝
//! ——Go 报成功，写出的是顶着那个扩展名的 zip。

use super::{apply_temp_dir_flag, prepare_temp_dir, require_flag_value, trim_space};
use crate::archive::{self, CompressOptions, EngineError, Format, PasswordTable};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::gopath;
use crate::contract::gotext;
use crate::contract::json::Json;

/// `--level` 缺省值（与标准库 DefaultCompression 的实际级别一致）
const DEFAULT_COMPRESS_LEVEL: i64 = 6;

/// `--jobs` 缺省值上限：min(核数, 32)——16~28 线程的桌面 CPU 缺省跑满（与压缩侧 64 的
/// 线程预算对齐）
const DEFAULT_JOBS_CAP: usize = 32;

/// `--jobs` 取值上限
const MAX_JOBS: i64 = 64;

/// 读得了、但写不了的归档 / 压缩扩展名（小写；tar 系的可写扩展名先判，`.tar.gz` 不会撞上 `.gz`）
const READ_ONLY_SUFFIXES: &[&str] = &[
    ".rar", ".cab", ".wim", ".iso", ".asar", ".ar", ".a", ".gz", ".bz2", ".zst", ".xz", ".lz4",
    ".lzma", ".br", ".z", ".uue", ".xxe", ".lz",
];

/// 输出扩展名是只读格式时拒绝的理由（rar 永不写是法律约束，其余是没有写入器的格式）
const RAR_REFUSED_TEXT: &str = "不能创建 rar 归档：RAR 格式的创建受 RARLAB 许可约束，zpack 只读不写——请改用 .zip / .7z / .tar 等扩展名";

/// 没给输入时的用法提示
const USAGE_TEXT: &str = "请指定打包对象：compress <目录> 或 <文件1> <文件2>... [--output out.zip|out.tar|out.tar.gz] [--exclude 名称]";

/// 分卷尺寸模板：介质 / 场景的标称容量。SI 十进制精确字节——介质容量的惯例如此；
/// 数字后缀仍按二进制 1024 基，两者并存
const VOLUME_TEMPLATES: &[(&str, i64)] = &[
    ("GMAIL", 25_000_000),
    ("CD650", 650_000_000),
    ("CD", 700_000_000),
    ("VCD", 700_000_000),
    ("FAT32", 4_294_967_295),
    ("DVD", 4_700_000_000),
    ("DVD5", 4_700_000_000),
    ("DVD9", 8_500_000_000),
    ("BD", 25_000_000_000),
    ("BD25", 25_000_000_000),
    ("BD50", 50_000_000_000),
];

/// `parseCompressArgs` 的解析结果（原文类字段保留用户输入，由门面校验）
struct CompressCliArgs {
    /// 位置参数：目录 / 文件
    inputs: Vec<String>,
    /// `--output`；空串 = 缺省（当前目录下 `<首个输入名>.zip`）
    output_path: String,
    /// `--exclude`（可重复）
    exclude_items: Vec<String>,
    /// `--volume-size` 原文；空串 = 不分卷
    volume_size_text: String,
    password: String,
    password_table_path: String,
    /// `--comment`
    comment: String,
    /// `--comment-file`（优先于 `--comment`）
    comment_file_path: String,
}

/// 解析 compress 的位置参数与旗标。带值旗标缺值即报错退出；未知旗标静默忽略；
/// `--jobs` / `--level` 的值留给门面校验（这里只占位跳过，防被当成输入路径）
fn parse_compress_args(command_args: &[String]) -> Result<CompressCliArgs, Outcome> {
    let mut parsed = CompressCliArgs {
        inputs: Vec::new(),
        output_path: String::new(),
        exclude_items: Vec::new(),
        volume_size_text: String::new(),
        password: String::new(),
        password_table_path: String::new(),
        comment: String::new(),
        comment_file_path: String::new(),
    };
    let arg_count = command_args.len();
    let mut arg_idx = 0;
    while arg_idx < arg_count {
        match command_args[arg_idx].as_str() {
            "--output" => {
                parsed.output_path = require_flag_value(command_args, arg_idx, "--output 缺少值")?;
                arg_idx += 1;
            }
            "--exclude" => {
                parsed.exclude_items.push(require_flag_value(
                    command_args,
                    arg_idx,
                    "--exclude 缺少值",
                )?);
                arg_idx += 1;
            }
            "--comment-file" => {
                parsed.comment_file_path = require_flag_value(
                    command_args,
                    arg_idx,
                    "--comment-file 缺少值（注释文件路径）",
                )?;
                arg_idx += 1;
            }
            "--comment" => {
                parsed.comment = require_flag_value(command_args, arg_idx, "--comment 缺少值")?;
                arg_idx += 1;
            }
            "--quiet" => {}
            "--password" => {
                parsed.password = require_flag_value(command_args, arg_idx, "--password 缺少值")?;
                arg_idx += 1;
            }
            "--password-table" => {
                parsed.password_table_path = require_flag_value(
                    command_args,
                    arg_idx,
                    "--password-table 缺少值（密码映射文件路径）",
                )?;
                arg_idx += 1;
            }
            "--volume-size" => {
                parsed.volume_size_text = require_flag_value(
                    command_args,
                    arg_idx,
                    "--volume-size 缺少值（如 100MB、1GB、65536）",
                )?;
                arg_idx += 1;
            }
            // 数值旗标：占位跳过其值，合法性由门面严格校验（缺值也留给门面走缺省）
            "--jobs" | "--level" => {
                if arg_idx + 1 < arg_count {
                    arg_idx += 1;
                }
            }
            // 值由 apply_temp_dir_flag 统一注入，此处占位跳过防被当成输入路径
            "--temp-dir" => {
                require_flag_value(command_args, arg_idx, "--temp-dir 缺少值（临时目录路径）")?;
                arg_idx += 1;
            }
            unknown_flag if unknown_flag.starts_with('-') => {
                // 未知旗标静默忽略（宽容语义）
            }
            positional => parsed.inputs.push(positional.to_string()),
        }
        arg_idx += 1;
    }
    Ok(parsed)
}

/// 未指定 `--output` 时的缺省产物：当前目录下 `<首个输入名>.zip`（缺省格式即 zip）
fn default_output_path(first_input: &str) -> String {
    let first_abs = gopath::abs(first_input).unwrap_or_else(|_| first_input.to_string());
    let output_path = format!("{}.zip", gopath::base(&first_abs));
    gopath::abs(&output_path).unwrap_or(output_path)
}

/// 输出扩展名是只读格式：点名拒绝，不落成顶着这个扩展名的 zip。能写的（zip / 7z / tar 系）
/// 与没写扩展名的都返回 None
fn unwritable_output_reason(absolute_output: &str) -> Option<String> {
    if archive::detect_write_format(absolute_output) != Format::Zip {
        return None;
    }
    let lower_output = absolute_output.to_lowercase();
    let suffix = READ_ONLY_SUFFIXES
        .iter()
        .find(|suffix| lower_output.ends_with(*suffix))?;
    Some(if *suffix == ".rar" {
        RAR_REFUSED_TEXT.to_string()
    } else {
        format!(
            "暂不支持写入 {suffix} 归档：zpack 只写 zip、7z 与 tar 系（.tar .tar.gz .tgz .tar.xz .txz .tar.bz2 .tbz2 .tar.zst .tzst），请换输出扩展名"
        )
    })
}

/// `--level`：0-9 严格校验（zip deflate 档、各压缩壳与 7z 共用）
pub(super) fn resolve_compress_level(level_text: &str, has_level: bool) -> Result<u32, String> {
    if !has_level {
        return Ok(DEFAULT_COMPRESS_LEVEL as u32);
    }
    match args::parse_int_strict(level_text) {
        Some(level) if (0..=9).contains(&level) => Ok(level as u32),
        _ => Err(format!("--level 需要 0-9 的整数，收到: {level_text}")),
    }
}

/// 压缩侧 `--jobs`：1-64 严格校验；缺省 min(核数, 32)
pub(super) fn resolve_compress_jobs(jobs_text: &str, has_jobs: bool) -> Result<usize, String> {
    if !has_jobs {
        return Ok(super::cpu_count().min(DEFAULT_JOBS_CAP));
    }
    match args::parse_int_strict(jobs_text) {
        Some(jobs) if (1..=MAX_JOBS).contains(&jobs) => Ok(jobs as usize),
        _ => Err(format!("--jobs 需要 1-64 的整数，收到: {jobs_text}")),
    }
}

/// 解析人读卷大小：`100MB` / `1GB` / `64KB` / `65536`（后缀不分大小写；纯数字 = 字节）
/// 或介质模板。失败文案里回显的是去掉后缀之后的原文（与 Go 同款）
fn parse_volume_size(text: &str) -> Result<i64, String> {
    let mut normalized = trim_space(&text.to_uppercase());
    if let Some((_, template_bytes)) = VOLUME_TEMPLATES
        .iter()
        .find(|(template_name, _)| *template_name == normalized)
    {
        return Ok(*template_bytes);
    }
    let multiplier: i64 = if let Some(rest) = normalized
        .strip_suffix("KB")
        .or_else(|| normalized.strip_suffix('K'))
    {
        normalized = rest.to_string();
        1024
    } else if let Some(rest) = normalized
        .strip_suffix("MB")
        .or_else(|| normalized.strip_suffix('M'))
    {
        normalized = rest.to_string();
        1024 * 1024
    } else if let Some(rest) = normalized
        .strip_suffix("GB")
        .or_else(|| normalized.strip_suffix('G'))
    {
        normalized = rest.to_string();
        1024 * 1024 * 1024
    } else if let Some(rest) = normalized.strip_suffix('B') {
        normalized = rest.to_string();
        1
    } else {
        1
    };
    let value_text = trim_space(&normalized);
    match args::parse_int_strict(&value_text).and_then(|value| {
        (value > 0)
            .then(|| value.checked_mul(multiplier))
            .flatten()
    }) {
        Some(total_bytes) => Ok(total_bytes),
        None => Err(format!(
            "--volume-size 需要 >0 的尺寸（如 100MB、1GB、65536）或模板（gmail/cd650/cd/vcd/fat32/dvd/dvd9/bd/bd50），收到: {value_text}"
        )),
    }
}

/// `engine.Compress` 的已解析入参
pub struct CompressArgs {
    /// 位置参数：目录 / 文件
    pub inputs: Vec<String>,
    /// `--output`；空串 = 缺省（当前目录下 `<首个输入名>.zip`）
    pub output: String,
    pub excludes: Vec<String>,
    /// `--volume-size` 原文；空串 = 不分卷
    pub volume_size_text: String,
    pub password: String,
    pub password_table_path: String,
    pub comment: String,
    /// `--comment-file`（优先于 `comment`）
    pub comment_file_path: String,
    /// `--level` 的原文
    pub level_text: String,
    /// 是否给了 `--level`
    pub has_level: bool,
    /// `--jobs` 的原文
    pub jobs_text: String,
    /// 是否给了 `--jobs`
    pub has_jobs: bool,
    /// `--quiet`：过程日志静默
    pub quiet: bool,
    /// `--temp-dir`；空串 = 系统默认
    pub temp_dir: String,
}

/// 压缩命令的编排：临时目录 → 入参非空 → 数值旗标 → 输入存在性 → 输出缺省 →
/// 分卷尺寸 → 注释文件 → 密码表 → 引擎
pub fn compress(cli_args: CompressArgs, hooks: &Hooks) -> Outcome {
    if let Err(temp_outcome) = prepare_temp_dir(&cli_args.temp_dir) {
        return temp_outcome;
    }
    if cli_args.inputs.is_empty() {
        return Outcome::error(USAGE_TEXT);
    }
    let level = match resolve_compress_level(&cli_args.level_text, cli_args.has_level) {
        Ok(level) => level,
        Err(level_err) => return Outcome::error(level_err),
    };
    let jobs = match resolve_compress_jobs(&cli_args.jobs_text, cli_args.has_jobs) {
        Ok(jobs) => jobs,
        Err(jobs_err) => return Outcome::error(jobs_err),
    };

    // 输入校验：逐项确认存在，缺谁报谁
    for input_path in &cli_args.inputs {
        let absolute_input = gopath::abs(input_path).unwrap_or_else(|_| input_path.clone());
        if std::fs::metadata(&absolute_input).is_err() {
            return Outcome::error(format!("路径不存在：{absolute_input}"));
        }
    }

    // 未指定 --output 时默认：当前目录下 <首个输入名>.zip
    let absolute_output = if cli_args.output.is_empty() {
        default_output_path(&cli_args.inputs[0])
    } else {
        gopath::abs(&cli_args.output).unwrap_or_else(|_| cli_args.output.clone())
    };
    if let Some(reason) = unwritable_output_reason(&absolute_output) {
        return Outcome::error(reason);
    }

    let volume_size = if cli_args.volume_size_text.is_empty() {
        0
    } else {
        match parse_volume_size(&cli_args.volume_size_text) {
            Ok(parsed_size) => parsed_size,
            Err(volume_err) => return Outcome::error(volume_err),
        }
    };

    // --comment-file 优先于 --comment：读文件内容作为归档注释
    let mut archive_comment = cli_args.comment.clone();
    if !cli_args.comment_file_path.is_empty() {
        match gopath::read_file(&cli_args.comment_file_path) {
            Ok(comment_data) => {
                archive_comment =
                    String::from_utf8_lossy(gotext::trim_space(&comment_data)).into_owned();
            }
            Err(comment_err) => return Outcome::error(format!("无法读取注释文件: {comment_err}")),
        }
    }

    let mut engine_options = CompressOptions {
        inputs: cli_args.inputs,
        output: absolute_output,
        excludes: cli_args.excludes,
        level,
        jobs,
        volume_size,
        password: cli_args.password,
        comment: archive_comment,
        password_resolver: None,
        temp_dir: trim_space(&cli_args.temp_dir),
    };
    if !cli_args.password_table_path.is_empty() {
        match PasswordTable::parse_file(&cli_args.password_table_path) {
            Ok(password_table) => engine_options.password_resolver = Some(password_table),
            Err(table_err) => return Outcome::error(table_err),
        }
    }

    let log = (!cli_args.quiet).then(|| hooks.log.clone());
    match archive::compress(&engine_options, log) {
        Ok(stats) => Outcome::success_json(&Json::object(vec![
            ("archive", Json::str(stats.archive)),
            ("file_count", Json::Int(stats.file_count as i64)),
            ("size_bytes", Json::Int(stats.size_bytes)),
        ])),
        Err(EngineError::Cancelled) => Outcome::error("操作已被用户取消（半成品已清理）"),
        Err(EngineError::Message(error_text)) => Outcome::error(error_text),
    }
}

/// `compress` 命令入口：解析 argv → 门面。临时目录先于解析落实（顺序与既有行为一致）
pub fn run_compress(command_args: &[String], hooks: &Hooks) -> Outcome {
    if let Err(temp_outcome) = apply_temp_dir_flag(command_args) {
        return temp_outcome;
    }
    let cli_args = match parse_compress_args(command_args) {
        Ok(cli_args) => cli_args,
        Err(parse_outcome) => return parse_outcome,
    };
    let (level_text, has_level) = args::flag_value(command_args, "--level")
        .map(|level_text| (level_text, true))
        .unwrap_or_default();
    let (jobs_text, has_jobs) = args::flag_value(command_args, "--jobs")
        .map(|jobs_text| (jobs_text, true))
        .unwrap_or_default();
    compress(
        CompressArgs {
            inputs: cli_args.inputs,
            output: cli_args.output_path,
            excludes: cli_args.exclude_items,
            volume_size_text: cli_args.volume_size_text,
            password: cli_args.password,
            password_table_path: cli_args.password_table_path,
            comment: cli_args.comment,
            comment_file_path: cli_args.comment_file_path,
            level_text,
            has_level,
            jobs_text,
            has_jobs,
            quiet: args::has_flag(command_args, "--quiet"),
            temp_dir: args::flag_value(command_args, "--temp-dir").unwrap_or_default(),
        },
        hooks,
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::contract::LogLine;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("zpack-compresscmd-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            ScratchDir(dir)
        }

        fn path(&self, relative: &str) -> String {
            self.0.join(relative).to_string_lossy().into_owned()
        }

        /// 造一个两文件的输入目录
        fn project(&self) -> String {
            std::fs::create_dir_all(self.path("proj/sub")).unwrap();
            std::fs::write(self.path("proj/a.txt"), "hello".repeat(300)).unwrap();
            std::fs::write(self.path("proj/sub/b.txt"), "world".repeat(200)).unwrap();
            self.path("proj")
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// 跑一条 compress：过程日志收进向量，返回输出与日志
    fn run(args: &[&str]) -> (Outcome, Vec<String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log_lines = Arc::clone(&lines);
        let hooks = Hooks {
            log: Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let outcome = run_compress(&argv(args), &hooks);
        (outcome, lines.lock().expect("日志锁").clone())
    }

    /// 失败输出的文案（信封里的 error_info）
    fn error_text(outcome: &Outcome) -> String {
        // 信封独占一行（结尾带换行）
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        stdout
            .trim_end()
            .strip_prefix(r#"{"is_success":false,"error_info":""#)
            .and_then(|rest| rest.strip_suffix(r#""}"#))
            .unwrap_or_else(|| panic!("不是失败信封: {stdout}"))
            .to_string()
    }

    /// 旗标解析：带值旗标缺值即报错；未知旗标静默忽略
    #[test]
    fn flag_parsing_and_missing_values() {
        for (args, expected) in [
            (vec!["x", "--output"], "--output 缺少值"),
            (vec!["x", "--exclude"], "--exclude 缺少值"),
            (
                vec!["x", "--comment-file"],
                "--comment-file 缺少值（注释文件路径）",
            ),
            (vec!["x", "--comment"], "--comment 缺少值"),
            (vec!["x", "--password"], "--password 缺少值"),
            (
                vec!["x", "--password-table"],
                "--password-table 缺少值（密码映射文件路径）",
            ),
            (
                vec!["x", "--volume-size"],
                "--volume-size 缺少值（如 100MB、1GB、65536）",
            ),
            (vec!["x", "--temp-dir"], "--temp-dir 缺少值（临时目录路径）"),
        ] {
            let (outcome, _) = run(&args);
            assert_eq!(outcome.exit_code, 1, "{args:?}");
            assert_eq!(error_text(&outcome), expected, "{args:?}");
        }
        // 数值旗标排在末尾（没有值）不当输入：留给门面走缺省
        let scratch = ScratchDir::new("flags");
        let project = scratch.project();
        for trailing_flags in [["--level"], ["--jobs"], ["--unknown-flag"]] {
            let output = scratch.path(&format!(
                "trailing-{}.zip",
                trailing_flags[0].trim_start_matches('-')
            ));
            let mut args = vec![project.as_str(), "--output", output.as_str()];
            args.extend(trailing_flags);
            let (outcome, _) = run(&args);
            assert_eq!(
                outcome.exit_code,
                0,
                "{trailing_flags:?}: {}",
                String::from_utf8_lossy(&outcome.stdout)
            );
            assert!(PathBuf::from(&output).exists());
        }
        // 数值旗标后面的值照单全收（哪怕看着像旗标），合法性由门面判
        let (outcome, _) = run(&[&project, "--level", "--jobs"]);
        assert_eq!(
            error_text(&outcome),
            "--level 需要 0-9 的整数，收到: --jobs"
        );
    }

    /// 校验顺序：临时目录 → 入参非空 → level → jobs → 输入存在性 → 分卷 → 注释 → 密码表
    #[test]
    fn validation_order() {
        let (outcome, _) = run(&[]);
        assert_eq!(error_text(&outcome), USAGE_TEXT);
        // 入参为空先于 level 报
        let (outcome, _) = run(&["--level", "11"]);
        assert_eq!(error_text(&outcome), USAGE_TEXT);
        let scratch = ScratchDir::new("order");
        let project = scratch.project();
        for (args, expected) in [
            (
                vec![project.as_str(), "--level", "11"],
                "--level 需要 0-9 的整数，收到: 11",
            ),
            (
                vec![project.as_str(), "--level", "x"],
                "--level 需要 0-9 的整数，收到: x",
            ),
            (
                vec![project.as_str(), "--level", "9", "--jobs", "0"],
                "--jobs 需要 1-64 的整数，收到: 0",
            ),
            (
                vec![project.as_str(), "--jobs", "65"],
                "--jobs 需要 1-64 的整数，收到: 65",
            ),
            // 输入不存在晚于数值旗标
            (
                vec!["/nope/zpack-missing", "--level", "-1"],
                "--level 需要 0-9 的整数，收到: -1",
            ),
            (
                vec!["/nope/zpack-missing"],
                "路径不存在：/nope/zpack-missing",
            ),
            (
                vec![project.as_str(), "--volume-size", "naver"],
                "--volume-size 需要 >0 的尺寸（如 100MB、1GB、65536）或模板（gmail/cd650/cd/vcd/fat32/dvd/dvd9/bd/bd50），收到: NAVER",
            ),
            (
                vec![
                    project.as_str(),
                    "--comment-file",
                    scratch.path("nope.txt").as_str(),
                ],
                &format!(
                    "无法读取注释文件: open {}: no such file or directory",
                    scratch.path("nope.txt")
                ),
            ),
            (
                vec![
                    project.as_str(),
                    "--password-table",
                    scratch.path("no-table.txt").as_str(),
                ],
                &format!(
                    "无法读取密码表: open {}: no such file or directory",
                    scratch.path("no-table.txt")
                ),
            ),
        ] {
            let (outcome, _) = run(&args);
            assert_eq!(outcome.exit_code, 1, "{args:?}");
            assert_eq!(error_text(&outcome), expected, "{args:?}");
        }
    }

    /// 分卷尺寸：模板（不分大小写）、数字后缀（二进制 1024 基）、纯数字
    #[test]
    fn volume_size_parsing() {
        assert_eq!(parse_volume_size("gmail"), Ok(25_000_000));
        assert_eq!(parse_volume_size(" DVD "), Ok(4_700_000_000));
        assert_eq!(parse_volume_size("bd50"), Ok(50_000_000_000));
        assert_eq!(parse_volume_size("fat32"), Ok(4_294_967_295));
        assert_eq!(parse_volume_size("100MB"), Ok(100 * 1024 * 1024));
        assert_eq!(parse_volume_size("64kb"), Ok(64 * 1024));
        assert_eq!(parse_volume_size("1G"), Ok(1024 * 1024 * 1024));
        assert_eq!(parse_volume_size("65536"), Ok(65_536));
        assert_eq!(parse_volume_size("4096B"), Ok(4_096));
        for bad in [
            "",
            "0",
            "-5",
            "abc",
            "12MBx",
            "100 XB",
            "9000000000GB",
            "17179869184GB",
            "9223372036854775807KB",
        ] {
            assert!(parse_volume_size(bad).is_err(), "{bad:?} 应当报错");
        }
    }

    /// 缺省产物 = 当前目录下 <首个输入名>.zip；`--output` 给了就用它（相对路径按当前目录解析）
    #[test]
    fn default_output_path_is_zip_in_cwd() {
        let current_dir = gopath::current_dir_go().unwrap();
        assert_eq!(
            default_output_path("proj"),
            format!("{current_dir}/proj.zip")
        );
        assert_eq!(
            default_output_path("/elsewhere/data.bin"),
            format!("{current_dir}/data.bin.zip")
        );
    }

    /// 端到端：三种写格式 + 分卷 + 注释文件 + 排除 + 密码；成功信封的键序与数值
    #[test]
    fn compress_end_to_end() {
        let scratch = ScratchDir::new("e2e");
        let project = scratch.project();

        // zip（缺省档位）：两条文件，产物字节数与落盘一致
        let zip_output = scratch.path("out.zip");
        let (outcome, logs) = run(&[&project, "--output", &zip_output]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{:?}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        let zip_len = std::fs::metadata(&zip_output).unwrap().len();
        assert_eq!(
            String::from_utf8_lossy(&outcome.stdout),
            format!(
                "{{\"is_success\":true,\"data\":{{\"archive\":\"{zip_output}\",\"file_count\":2,\"size_bytes\":{zip_len}}}}}\n"
            )
        );
        // 开始日志之后的参数一个都不落进日志（参数可能含密码）
        assert!(
            logs.iter()
                .all(|line| !line.contains(&project) && !line.contains("out.zip")),
            "{logs:?}"
        );

        // tar.gz + 分卷模板 + 注释文件：产物是首卷
        let comment_path = scratch.path("comment.txt");
        std::fs::write(&comment_path, "  分卷说明\n".repeat(50).as_bytes()).unwrap();
        let tgz_output = scratch.path("out.tar.gz");
        let (outcome, _) = run(&[&project, "--output", &tgz_output, "--volume-size", "cd"]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{:?}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        assert!(
            PathBuf::from(&tgz_output).exists(),
            "模板 700MB：不切分，保持原名"
        );

        // 随机数据压不动：整档超过单卷才会切
        let mut blob = Vec::with_capacity(200_000);
        let mut state = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..200_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            blob.push(state as u8);
        }
        std::fs::write(scratch.path("proj/blob.bin"), &blob).unwrap();
        let tgz_output = scratch.path("split.tar.gz");
        let (outcome, _) = run(&[
            &project,
            "--output",
            &tgz_output,
            "--volume-size",
            "64KB",
            "--comment-file",
            &comment_path,
        ]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{:?}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        assert!(
            stdout.contains(&format!(r#""archive":"{tgz_output}.001""#)),
            "{stdout}"
        );
        assert!(!PathBuf::from(&tgz_output).exists());

        // tar.bz2 / tbz2：Go 只能读不能写，这里写得出来
        for name in ["out.tar.bz2", "out.tbz2"] {
            let output = scratch.path(name);
            let (outcome, _) = run(&[&project, "--output", &output]);
            assert_eq!(outcome.exit_code, 0, "{name}");
            assert_eq!(std::fs::read(&output).unwrap()[..3], b"BZh"[..]);
        }

        // 排除 + 密码 + 临时目录旗标
        let temp_dir = scratch.path("tmp/nested");
        let locked_output = scratch.path("locked.zip");
        let (outcome, _) = run(&[
            &project,
            "--output",
            &locked_output,
            "--exclude",
            "b.txt",
            "--password",
            "pw",
            "--temp-dir",
            &temp_dir,
        ]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{:?}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        assert!(PathBuf::from(&temp_dir).is_dir(), "--temp-dir 不存在自动建");
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        // 排除了 b.txt：a.txt 与 blob.bin 两条
        assert!(stdout.contains(r#""file_count":2"#), "{stdout}");
    }

    /// 输出扩展名是只读格式（rar / cab / 单流压缩等）：点名拒绝，不留文件；
    /// tar 系与不认识的扩展名照常
    #[test]
    fn read_only_extensions_are_refused() {
        let scratch = ScratchDir::new("readonly-ext");
        let project = scratch.project();
        let other_text = "暂不支持写入 .{扩展名} 归档：zpack 只写 zip、7z 与 tar 系（.tar .tar.gz .tgz .tar.xz .txz .tar.bz2 .tbz2 .tar.zst .tzst），请换输出扩展名";
        for (name, expected) in [
            ("out.rar", RAR_REFUSED_TEXT.to_string()),
            ("out.RAR", RAR_REFUSED_TEXT.to_string()),
            ("out.cab", other_text.replace("{扩展名}", "cab")),
            ("out.wim", other_text.replace("{扩展名}", "wim")),
            ("out.gz", other_text.replace("{扩展名}", "gz")),
            ("out.ZST", other_text.replace("{扩展名}", "zst")),
        ] {
            let output = scratch.path(name);
            let (outcome, _) = run(&[&project, "--output", &output]);
            assert_eq!(outcome.exit_code, 1, "{name}");
            assert_eq!(error_text(&outcome), expected, "{name}");
            assert!(!PathBuf::from(&output).exists(), "{name} 不该留下文件");
        }
        // `.tar.gz` 以 .gz 收尾但写得出来；不认识的扩展名照常落 zip
        assert_eq!(unwritable_output_reason("/tmp/a.tar.gz"), None);
        assert_eq!(unwritable_output_reason("/tmp/a.TGZ"), None);
        assert_eq!(unwritable_output_reason("/tmp/a.7z"), None);
        assert_eq!(unwritable_output_reason("/tmp/a.weird"), None);
        assert_eq!(unwritable_output_reason("/tmp/no-extension"), None);
        for name in ["ok.tar.gz", "ok.weird"] {
            let output = scratch.path(name);
            let (outcome, _) = run(&[&project, "--output", &output]);
            assert_eq!(outcome.exit_code, 0, "{name}");
            assert!(PathBuf::from(&output).exists());
        }
    }
}
