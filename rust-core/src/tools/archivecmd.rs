//! 归档读侧的 CLI 面：`zpack extract` / `list` / `test` / `info`。
//!
//! `cli/commands.go` 的 `runExtract`、`cli/list.go` 的 `runList` / `runTest` / `runInfo` 与
//! `golang-core/engine/archive.go` 的 `Extract` / `List` / `Test` / `Info` 的移植：
//! 解析 argv → 补缺省值、按固定顺序校验（文案即对外 `error_info`）→ 调引擎 → 输出契约。

use super::{apply_temp_dir_flag, prepare_temp_dir, require_flag_value, trim_space};
use crate::archive::{self, ArchiveInfo, EngineError, ExtractOptions, PasswordTable};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::gopath;
use crate::contract::json::Json;

/// `--jobs` 的取值上限（压缩与解压共用）
const MAX_JOBS: i64 = 64;

// ── extract ──

/// `parseExtractArgs` 的解析结果（原文类字段保留用户输入，由门面校验）
struct ExtractCliArgs {
    archive_path: String,
    output_dir_path: String,
    password: String,
    password_table_path: String,
}

/// 解析 extract 的位置参数与旗标：归档路径 / `--output` 目录 / `--password` 值。
/// 带值旗标缺值即报错退出；未知旗标静默忽略（`--force` 的语义另由 [`args::has_flag`] 读）
fn parse_extract_args(command_args: &[String]) -> Result<ExtractCliArgs, Outcome> {
    let mut parsed = ExtractCliArgs {
        archive_path: String::new(),
        output_dir_path: String::new(),
        password: String::new(),
        password_table_path: String::new(),
    };
    let arg_count = command_args.len();
    let mut arg_idx = 0;
    while arg_idx < arg_count {
        match command_args[arg_idx].as_str() {
            "--password-table" => {
                parsed.password_table_path = require_flag_value(
                    command_args,
                    arg_idx,
                    "--password-table 缺少值（密码映射文件路径）",
                )?;
                arg_idx += 1;
            }
            // 这两个是 compress 的旗标，extract 只负责不把它们的后继值当成归档路径
            "--comment-file" => {
                require_flag_value(
                    command_args,
                    arg_idx,
                    "--comment-file 缺少值（注释文件路径）",
                )?;
                arg_idx += 1;
            }
            "--comment" => {
                require_flag_value(command_args, arg_idx, "--comment 缺少值")?;
                arg_idx += 1;
            }
            "--quiet" => {}
            "--password" => {
                parsed.password = require_flag_value(command_args, arg_idx, "--password 缺少值")?;
                arg_idx += 1;
            }
            "--output" => {
                parsed.output_dir_path =
                    require_flag_value(command_args, arg_idx, "--output 缺少值")?;
                arg_idx += 1;
            }
            // 数值旗标：占位跳过其值，合法性由门面严格校验（缺值也留给门面走缺省）
            "--jobs" => {
                if arg_idx + 1 < arg_count {
                    arg_idx += 1;
                }
            }
            // 值由 apply_temp_dir_flag 统一注入，此处占位跳过防被当归档路径
            "--temp-dir" => {
                require_flag_value(command_args, arg_idx, "--temp-dir 缺少值（临时目录路径）")?;
                arg_idx += 1;
            }
            unknown_flag if unknown_flag.starts_with('-') => {
                // 未知旗标静默忽略（宽容语义）
            }
            positional => {
                if parsed.archive_path.is_empty() {
                    parsed.archive_path = positional.to_string();
                }
            }
        }
        arg_idx += 1;
    }
    Ok(parsed)
}

/// 解压侧 `--jobs` 缺省值：`max(1, 核数/2)`——业界主流惯例
pub(super) fn default_extract_jobs() -> i64 {
    (super::cpu_count() as i64 / 2).max(1)
}

/// 解压侧 `--jobs`：1-64 严格校验
fn resolve_extract_jobs(jobs_text: &str, has_jobs: bool) -> Result<usize, String> {
    if !has_jobs {
        return Ok(default_extract_jobs() as usize);
    }
    match args::parse_int_strict(jobs_text) {
        Some(jobs) if (1..=MAX_JOBS).contains(&jobs) => Ok(jobs as usize),
        _ => Err(format!("--jobs 需要 1-64 的整数，收到: {jobs_text}")),
    }
}

/// `engine.Extract` 的已解析入参
pub struct ExtractArgs {
    /// 归档路径
    pub archive: String,
    /// `--output`；空串 = 智能解压（unar 语义）
    pub output_dir: String,
    pub password: String,
    pub password_table_path: String,
    /// `--force`：覆盖已存在
    pub force: bool,
    /// `--jobs` 的原文
    pub jobs_text: String,
    /// 是否给了 `--jobs`
    pub has_jobs: bool,
    /// `--quiet`：过程日志静默
    pub quiet: bool,
    /// `--temp-dir`；空串 = 系统默认
    pub temp_dir: String,
}

/// 解压命令的编排：临时目录 → 入参非空 → 并行度 → 归档存在性 → 密码表 → 引擎
pub fn extract(cli_args: ExtractArgs, hooks: &Hooks) -> Outcome {
    if let Err(temp_outcome) = prepare_temp_dir(&cli_args.temp_dir) {
        return temp_outcome;
    }
    if cli_args.archive.is_empty() {
        return Outcome::error(
            "请指定归档：extract <归档.zip|.tar|.tar.gz> [--output 目录] [--jobs N] [--force]",
        );
    }
    let jobs = match resolve_extract_jobs(&cli_args.jobs_text, cli_args.has_jobs) {
        Ok(jobs) => jobs,
        Err(jobs_err) => return Outcome::error(jobs_err),
    };

    if let Err(smb_err) = gopath::resolve_smb_uri(&cli_args.archive) {
        return Outcome::error(smb_err);
    }
    let resolved_output_dir = match gopath::resolve_smb_uri(&cli_args.output_dir) {
        Ok(Some(mapped)) => mapped,
        Ok(None) => cli_args.output_dir.clone(),
        Err(smb_err) => return Outcome::error(smb_err),
    };

    let absolute_archive = gopath::abs(&cli_args.archive).unwrap_or(cli_args.archive.clone());
    if std::fs::metadata(&absolute_archive).is_err() {
        return Outcome::error(format!("路径不存在：{absolute_archive}"));
    }

    let mut engine_options = ExtractOptions {
        archive_path: absolute_archive,
        output_dir: resolved_output_dir,
        force: cli_args.force,
        jobs,
        password: cli_args.password,
        password_resolver: None,
        temp_dir: trim_space(&cli_args.temp_dir).to_string(),
    };
    if !cli_args.password_table_path.is_empty() {
        match PasswordTable::parse_file(&cli_args.password_table_path) {
            Ok(password_table) => engine_options.password_resolver = Some(password_table),
            Err(table_err) => return Outcome::error(table_err),
        }
    }
    let log = (!cli_args.quiet).then(|| hooks.log.clone());
    match archive::extract(&engine_options, log) {
        Ok(stats) => Outcome::success_json(&Json::object(vec![
            ("output", Json::str(stats.output)),
            ("file_count", Json::Int(stats.file_count)),
            ("size_bytes", Json::Int(stats.size_bytes)),
            ("skipped", Json::Int(stats.skipped)),
        ])),
        Err(EngineError::Cancelled) => Outcome::error("操作已被用户取消（已解出的文件保留）"),
        Err(EngineError::Message(error_text)) => Outcome::error(error_text),
    }
}

/// `extract` 命令入口：解析 argv → 门面。临时目录先于解析落实
pub fn run_extract(command_args: &[String], hooks: &Hooks) -> Outcome {
    if let Err(temp_outcome) = apply_temp_dir_flag(command_args) {
        return temp_outcome;
    }
    let cli_args = match parse_extract_args(command_args) {
        Ok(cli_args) => cli_args,
        Err(parse_outcome) => return parse_outcome,
    };
    let (jobs_text, has_jobs) = args::flag_value(command_args, "--jobs")
        .map(|jobs_text| (jobs_text, true))
        .unwrap_or_default();
    extract(
        ExtractArgs {
            archive: cli_args.archive_path,
            output_dir: cli_args.output_dir_path,
            password: cli_args.password,
            password_table_path: cli_args.password_table_path,
            force: args::has_flag(command_args, "--force"),
            jobs_text,
            has_jobs,
            quiet: args::has_flag(command_args, "--quiet"),
            temp_dir: args::flag_value(command_args, "--temp-dir").unwrap_or_default(),
        },
        hooks,
    )
}

// ── list / test / info ──

/// 入参非空 → 绝对化并确认存在（list / test / info 的入口校验）；
/// 失败时直接给出对外的 `Outcome`，调用点原样早退
fn resolve_archive_input(archive_path: &str) -> Result<String, Outcome> {
    if archive_path.is_empty() {
        return Err(Outcome::error("请指定归档文件路径"));
    }
    if let Err(smb_err) = gopath::resolve_smb_uri(archive_path) {
        return Err(Outcome::error(smb_err));
    }
    let absolute_path = gopath::abs(archive_path).unwrap_or_else(|_| archive_path.to_string());
    if std::fs::metadata(&absolute_path).is_err() {
        return Err(Outcome::error(format!("路径不存在：{absolute_path}")));
    }
    Ok(absolute_path)
}

/// 归档元数据 → 输出契约（键序 = Go 结构体的声明序；注释与条目明细为空时省略）
fn archive_info_json(info: &ArchiveInfo, with_entries: bool) -> Json {
    let mut fields = vec![("format", Json::str(info.format))];
    if !info.comment.is_empty() {
        fields.push(("comment", Json::str(info.comment.lossy_text())));
    }
    fields.extend([
        ("entry_count", Json::Int(info.entries.len() as i64)),
        ("file_count", Json::Int(info.file_count)),
        ("dir_count", Json::Int(info.dir_count)),
        ("total_uncompressed", Json::Int(info.total_uncompressed)),
        ("total_compressed", Json::Int(info.total_compressed)),
        ("archive_size", Json::Int(info.archive_size)),
        ("compression_ratio", Json::Float(info.compression_ratio)),
        ("encrypted", Json::Bool(info.encrypted)),
    ]);
    if with_entries && !info.entries.is_empty() {
        let entries = info
            .entries
            .iter()
            .map(|entry| {
                Json::object(vec![
                    ("name", Json::str(entry.name.lossy_text())),
                    ("size", Json::Int(entry.size)),
                    ("compressed_size", Json::Int(entry.compressed_size)),
                    ("is_dir", Json::Bool(entry.is_dir)),
                    ("encrypted", Json::Bool(entry.encrypted)),
                ])
            })
            .collect();
        fields.push(("entries", Json::Array(entries)));
    }
    Json::object(fields)
}

/// list / info 的 `--password`：加密头的归档（7z / rar）没密码连条目都列不出
fn listing_password(command_args: &[String]) -> String {
    args::flag_value(command_args, "--password").unwrap_or_default()
}

/// `list` 命令：归档内容明细（名 / 尺寸 / 加密标记，不解压）
pub fn run_list(command_args: &[String]) -> Outcome {
    let archive_path = args::first_positional(command_args).unwrap_or_default();
    let resolved_path = match resolve_archive_input(&archive_path) {
        Ok(resolved_path) => resolved_path,
        Err(resolve_outcome) => return resolve_outcome,
    };
    match archive::list_archive(&resolved_path, &listing_password(command_args)) {
        Ok(info) => Outcome::success_json(&archive_info_json(&info, true)),
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// `test` 命令：逐条 CRC / 认证码校验，不写盘；有失败条目 = 判定类失败。
/// 带密码时加密条目一并校验；无密码遇加密条目计入失败
pub fn run_test(command_args: &[String]) -> Outcome {
    let archive_path = args::first_positional(command_args).unwrap_or_default();
    let resolved_path = match resolve_archive_input(&archive_path) {
        Ok(resolved_path) => resolved_path,
        Err(resolve_outcome) => return resolve_outcome,
    };
    let password = args::flag_value(command_args, "--password").unwrap_or_default();
    let report = match archive::test_archive(&resolved_path, &password) {
        Ok(report) => report,
        Err(engine_err) => return Outcome::error(engine_err.to_string()),
    };
    if !report.failures.is_empty() {
        let failures = report
            .failures
            .iter()
            .map(|failure| Json::str(failure.clone()))
            .collect();
        return Outcome::verdict_failure(&Json::object(vec![
            ("format", Json::str(report.format)),
            ("tested_entries", Json::Int(report.tested_entries)),
            ("failed_count", Json::Int(report.failures.len() as i64)),
            ("failures", Json::Array(failures)),
        ]));
    }
    Outcome::success_json(&Json::object(vec![
        ("format", Json::str(report.format)),
        ("tested_entries", Json::Int(report.tested_entries)),
        ("all_ok", Json::Bool(true)),
    ]))
}

/// `info` 命令：归档元数据（不带条目明细）
pub fn run_info(command_args: &[String]) -> Outcome {
    let archive_path = args::first_positional(command_args).unwrap_or_default();
    let resolved_path = match resolve_archive_input(&archive_path) {
        Ok(resolved_path) => resolved_path,
        Err(resolve_outcome) => return resolve_outcome,
    };
    match archive::list_archive(&resolved_path, &listing_password(command_args)) {
        Ok(info) => Outcome::success_json(&archive_info_json(&info, false)),
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::super::testutil::{ScratchDir, argv, error_text, stdout_text};
    use super::*;
    use crate::archive::tarfixture;

    /// gzip 单文件流：现压
    fn gzip_bytes(plain: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(plain).expect("压");
        encoder.finish().expect("收尾")
    }

    /// 单文件压缩流的 test：整条流读到尾算通过（1 个条目）；截断是判定失败——结论带回、exit 1
    #[test]
    fn single_stream_test_reports_a_verdict() {
        let scratch = ScratchDir::new("archive-stream", "test");
        let plain: Vec<u8> = b"single stream payload\n".repeat(64);
        let whole = gzip_bytes(&plain);

        let good = scratch.path("notes.txt.gz");
        std::fs::write(&good, &whole).expect("写夹具");
        let outcome = run_test(&argv(&[good.as_str()]));
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(
            stdout_text(&outcome),
            "{\"is_success\":true,\"data\":{\"format\":\"gzip\",\"tested_entries\":1,\"all_ok\":true}}"
        );

        let cut = scratch.path("cut.txt.gz");
        std::fs::write(&cut, &whole[..whole.len() / 2]).expect("写夹具");
        let outcome = run_test(&argv(&[cut.as_str()]));
        assert_eq!(outcome.exit_code, 1);
        assert_eq!(
            stdout_text(&outcome),
            "{\"is_success\":false,\"data\":{\"format\":\"gzip\",\"tested_entries\":0,\"failed_count\":1,\
             \"failures\":[\"gzip 流被截断（数据不完整）\"]}}"
        );
    }

    /// 压缩壳的流在能解出一个头块之前就断了：不再报「暂不支持列出 gzip 格式内容」——list 说损坏，
    /// test 把结论带回。完好的单文件流与 uuencode 没有内容清单，list 说清楚
    #[test]
    fn damaged_compressed_head_is_called_damaged() {
        let scratch = ScratchDir::new("archive-stream", "damaged");
        let tar_stream = tarfixture::build_tar(
            &[tarfixture::file("root/a.txt", b"payload")],
            tarfixture::BuildOptions::default(),
        );
        let whole = gzip_bytes(&tar_stream);

        let cut = scratch.path("cut.tar.gz");
        std::fs::write(&cut, &whole[..14]).expect("写夹具");
        let outcome = run_list(&argv(&[cut.as_str()]));
        assert_eq!(
            error_text(&outcome),
            "无法读取 gzip 归档: gzip 流被截断（数据不完整）"
        );
        let outcome = run_test(&argv(&[cut.as_str()]));
        assert_eq!(outcome.exit_code, 1);
        assert_eq!(
            stdout_text(&outcome),
            "{\"is_success\":false,\"data\":{\"format\":\"gzip\",\"tested_entries\":0,\"failed_count\":1,\
             \"failures\":[\"gzip 流被截断（数据不完整）\"]}}"
        );

        let plain = scratch.path("plain.txt.gz");
        std::fs::write(&plain, gzip_bytes(b"single stream payload\n")).expect("写夹具");
        for command in [run_list as fn(&[String]) -> Outcome, run_info] {
            let outcome = command(&argv(&[plain.as_str()]));
            assert_eq!(
                error_text(&outcome),
                "gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验"
            );
        }
    }
}
