//! convert 的 CLI 面：`cli/convert.go` 的移植——读任意可读格式 → 解到临时目录 → 写目标格式 →
//! 清理临时目录。读与写都走 Rust 自己的引擎（读侧全部格式原生；写侧 zip / tar 系 / 7z）。
//!
//! 比 Go 多做的：转换是原样的——中转目录里的条目一个不少（Go 的中转压缩照套默认垃圾清单和
//! `.zpackignore`：源归档里的 `.DS_Store`、`__MACOSX/` 会悄悄丢掉，当前目录里碰巧有一份
//! `.zpackignore` 还会丢得更多）；输出可以是 `.tar.bz2` / `.tbz2` / `.7z`（Go 的白名单里没有——
//! 它写不了 bz2，也没把 7z 接进 convert）；`--level` / `--jobs` 给错了报错（Go 悄悄用缺省值）；
//! 缺省输出名用自家的归档基名函数（`.001` 分卷、更多扩展名都剥得掉）。

use super::archivecmd::default_extract_jobs;
use super::compresscmd::{resolve_compress_jobs, resolve_compress_level};
use super::{RemoveDirOnDrop, apply_temp_dir_flag, make_temp_dir, require_flag_value, trim_space};
use crate::archive::{self, CompressOptions, CompressStats, ExtractOptions, ExtractStats};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::gopath;
use crate::contract::json::Json;
use std::path::PathBuf;

/// 没给源归档时的用法提示
const USAGE_TEXT: &str = "用法: convert <源归档> [输出路径] [--level N] [--jobs N] [--password 值]";

/// 输出扩展名不在白名单时的文案
const UNSUPPORTED_OUTPUT_TEXT: &str = "输出格式暂不支持（支持 .zip/.tar/.tar.gz/.tar.xz/.tar.zst）";

/// 可写的输出扩展名（与 compress 的写格式同一清单）
const CONVERTIBLE_SUFFIXES: &[&str] = &[
    ".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tzst", ".tar.bz2", ".tbz2",
    ".7z",
];

/// 中转目录名前缀
const TEMP_DIR_PREFIX: &str = "zpack-convert-";

/// `runConvert` 的解析结果
struct ConvertCliArgs {
    input_path: String,
    output_path: String,
    password: String,
    /// `--level` 的原文
    level_text: String,
    /// 是否给了带值的 `--level`
    has_level: bool,
    /// `--jobs` 的原文
    jobs_text: String,
    /// 是否给了带值的 `--jobs`
    has_jobs: bool,
}

/// 解析位置参数与旗标：第一个位置参数是源归档，第二个是输出路径。
/// 带值旗标缺值即报错退出；未知旗标静默忽略
fn parse_convert_args(command_args: &[String]) -> Result<ConvertCliArgs, Outcome> {
    let mut parsed = ConvertCliArgs {
        input_path: String::new(),
        output_path: String::new(),
        password: String::new(),
        level_text: String::new(),
        has_level: false,
        jobs_text: String::new(),
        has_jobs: false,
    };
    let arg_count = command_args.len();
    let mut arg_idx = 0;
    while arg_idx < arg_count {
        match command_args[arg_idx].as_str() {
            "--password" => {
                parsed.password = require_flag_value(command_args, arg_idx, "--password 缺少值")?;
                arg_idx += 1;
            }
            "--quiet" => {}
            // 值由 apply_temp_dir_flag 统一注入，此处占位跳过
            "--temp-dir" => {
                require_flag_value(command_args, arg_idx, "--temp-dir 缺少值（临时目录路径）")?;
                arg_idx += 1;
            }
            // 数值旗标带值才算给了（合法性由下面校验）；缺值的裸旗标按没给算，用缺省值
            "--level" if arg_idx + 1 < arg_count => {
                parsed.level_text = command_args[arg_idx + 1].clone();
                parsed.has_level = true;
                arg_idx += 1;
            }
            "--jobs" if arg_idx + 1 < arg_count => {
                parsed.jobs_text = command_args[arg_idx + 1].clone();
                parsed.has_jobs = true;
                arg_idx += 1;
            }
            unknown_flag if unknown_flag.starts_with('-') => {}
            positional => {
                if parsed.input_path.is_empty() {
                    parsed.input_path = positional.to_string();
                } else if parsed.output_path.is_empty() {
                    parsed.output_path = positional.to_string();
                }
            }
        }
        arg_idx += 1;
    }
    Ok(parsed)
}

/// 缺省输出：源归档所在目录下的 `<归档基名>.zip`（复合扩展名与 `.001` 分卷后缀都剥掉）
fn default_output_path(absolute_input: &str) -> String {
    let base_name = archive::source::strip_split_suffix(&gopath::base(absolute_input));
    let base_name = archive::archive_base_name(&base_name);
    gopath::join(&[&gopath::dir(absolute_input), &format!("{base_name}.zip")])
}

/// 输出路径的格式标识（显示用）
fn output_format_label(absolute_output: &str) -> &'static str {
    let lower_output = absolute_output.to_lowercase();
    for (suffix, label) in [
        (".tar.gz", "tar.gz"),
        (".tgz", "tar.gz"),
        (".tar.xz", "tar.xz"),
        (".txz", "tar.xz"),
        (".tar.zst", "tar.zst"),
        (".tzst", "tar.zst"),
        (".tar.bz2", "tar.bz2"),
        (".tbz2", "tar.bz2"),
        (".7z", "7z"),
        (".tar", "tar"),
    ] {
        if lower_output.ends_with(suffix) {
            return label;
        }
    }
    "zip"
}

/// `convert` 命令入口：解析 argv → 校验 → 中转目录 → 解压 → 压缩 → 清理
pub fn run_convert(command_args: &[String], hooks: &Hooks) -> Outcome {
    let cli_args = match parse_convert_args(command_args) {
        Ok(cli_args) => cli_args,
        Err(parse_outcome) => return parse_outcome,
    };
    if cli_args.input_path.is_empty() {
        return Outcome::error(USAGE_TEXT);
    }

    // 输入校验
    let absolute_input =
        gopath::abs(&cli_args.input_path).unwrap_or_else(|_| cli_args.input_path.clone());
    if std::fs::metadata(&absolute_input).is_err() {
        return Outcome::error(format!("路径不存在：{absolute_input}"));
    }

    // 缺省输出：源基名 + .zip
    let absolute_output = if cli_args.output_path.is_empty() {
        default_output_path(&absolute_input)
    } else {
        gopath::abs(&cli_args.output_path).unwrap_or_else(|_| cli_args.output_path.clone())
    };

    // 输出格式校验：白名单扩展名（rar 等只读格式不会被悄悄写成 zip）
    let lower_output = absolute_output.to_lowercase();
    if !CONVERTIBLE_SUFFIXES
        .iter()
        .any(|suffix| lower_output.ends_with(suffix))
    {
        return Outcome::error(UNSUPPORTED_OUTPUT_TEXT);
    }

    let quiet = args::has_flag(command_args, "--quiet");
    let level = match resolve_compress_level(&cli_args.level_text, cli_args.has_level) {
        Ok(level) => level,
        Err(level_err) => return Outcome::error(level_err),
    };
    let jobs = match resolve_compress_jobs(&cli_args.jobs_text, cli_args.has_jobs) {
        Ok(jobs) => jobs,
        Err(jobs_err) => return Outcome::error(jobs_err),
    };

    // 中转目录（--temp-dir 指定基址：Windows 系统盘小的场景把中转空间放到目标盘）
    if let Err(temp_outcome) = apply_temp_dir_flag(command_args) {
        return temp_outcome;
    }
    let temp_base = args::flag_value(command_args, "--temp-dir")
        .map(|temp_text| trim_space(&temp_text))
        .unwrap_or_default();
    let temp_dir = match make_temp_dir(&temp_base, TEMP_DIR_PREFIX) {
        Ok(temp_dir) => temp_dir,
        Err(temp_err) => return Outcome::error(format!("无法创建临时目录: {temp_err}")),
    };

    // 管线：成功失败都清掉中转目录
    let pipeline_outcome = {
        let _cleanup = RemoveDirOnDrop(temp_dir.clone());
        convert_pipeline(
            &ConvertPlan {
                absolute_input: absolute_input.clone(),
                absolute_output: absolute_output.clone(),
                password: cli_args.password,
                level,
                jobs,
                temp_dir,
                temp_base,
            },
            quiet,
            hooks,
        )
    };

    let output_format = output_format_label(&absolute_output);
    match pipeline_outcome {
        Ok((extract_stats, compress_stats)) => Outcome::success_json(&Json::object(vec![
            ("source", Json::str(absolute_input)),
            ("archive", Json::str(absolute_output)),
            ("format", Json::str(output_format)),
            ("source_files", Json::Int(extract_stats.file_count)),
            ("file_count", Json::Int(compress_stats.file_count as i64)),
            ("size_bytes", Json::Int(compress_stats.size_bytes)),
        ])),
        Err(failure_text) => Outcome::error(failure_text),
    }
}

/// 管线的已解析入参
struct ConvertPlan {
    absolute_input: String,
    absolute_output: String,
    password: String,
    level: u32,
    jobs: usize,
    /// 中转目录（解压的落点）
    temp_dir: PathBuf,
    /// `--temp-dir` 基址（引擎溢写用的临时位置）；空串 = 系统默认
    temp_base: String,
}

/// 解压到中转目录 → 把顶层条目原样打成目标格式。失败文案即对外 `error_info`
fn convert_pipeline(
    plan: &ConvertPlan,
    quiet: bool,
    hooks: &Hooks,
) -> Result<(ExtractStats, CompressStats), String> {
    let log = (!quiet).then(|| hooks.log.clone());
    if !quiet {
        hooks.logf(format!("读取 {} ...", gopath::base(&plan.absolute_input)));
    }
    let temp_dir_text = plan.temp_dir.to_string_lossy().into_owned();
    let extract_stats = archive::extract(
        &ExtractOptions {
            archive_path: plan.absolute_input.clone(),
            output_dir: temp_dir_text,
            force: true,
            jobs: default_extract_jobs() as usize,
            password: plan.password.clone(),
            password_resolver: None,
            temp_dir: plan.temp_base.clone(),
        },
        log.clone(),
    )
    .map_err(|extract_err| format!("读取源归档失败: {extract_err}"))?;

    // 中转目录的顶层条目就是新归档的顶层；按名字排（Go `os.ReadDir` 的顺序）
    let read_failed = |io_err: std::io::Error| {
        format!(
            "无法读取临时目录: {}",
            gopath::go_path_error_os("open", plan.temp_dir.as_os_str(), &io_err)
        )
    };
    let mut inputs: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&plan.temp_dir).map_err(read_failed)? {
        let entry = entry.map_err(read_failed)?;
        inputs.push(entry.path().to_string_lossy().into_owned());
    }
    if inputs.is_empty() {
        return Err("源归档为空，无法转换".to_string());
    }
    inputs.sort();
    let tasks = archive::collect_all_entries(&inputs)
        .map_err(|collect_err| format!("写入目标归档失败: {collect_err}"))?;
    if !quiet {
        hooks.logf(format!("写入 {} ...", gopath::base(&plan.absolute_output)));
    }
    let compress_stats = archive::compress_tasks(
        &CompressOptions {
            inputs,
            output: plan.absolute_output.clone(),
            excludes: Vec::new(),
            level: plan.level,
            jobs: plan.jobs,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: plan.temp_base.clone(),
        },
        &tasks,
        log,
    );
    match compress_stats {
        Ok(compress_stats) => Ok((extract_stats, compress_stats)),
        Err(compress_err) => {
            let _ = std::fs::remove_file(&plan.absolute_output); // 清理半成品
            Err(format!("写入目标归档失败: {compress_err}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::archive::list_archive;
    use crate::contract::LogLine;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("zpack-convertcmd-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            ScratchDir(dir)
        }

        fn path(&self, relative: &str) -> String {
            self.0.join(relative).to_string_lossy().into_owned()
        }

        /// 造一个源目录（两个文件 + 子目录），返回它的路径
        fn source_tree(&self) -> String {
            std::fs::create_dir_all(self.path("src/sub")).unwrap();
            std::fs::write(self.path("src/a.txt"), "convert me 中文".repeat(20)).unwrap();
            std::fs::write(self.path("src/sub/b.bin"), vec![7u8; 5000]).unwrap();
            self.path("src")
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

    /// 跑一条命令：过程日志收进向量
    fn run(args: &[&str]) -> (Outcome, Vec<String>) {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_lines = std::sync::Arc::clone(&lines);
        let hooks = Hooks {
            log: std::sync::Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let outcome = run_convert(&argv(args), &hooks);
        (outcome, lines.lock().expect("日志锁").clone())
    }

    /// 失败输出的文案（信封里的 error_info）
    fn error_text(outcome: &Outcome) -> String {
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        stdout
            .trim_end()
            .strip_prefix(r#"{"is_success":false,"error_info":""#)
            .and_then(|rest| rest.strip_suffix(r#""}"#))
            .unwrap_or_else(|| panic!("不是失败信封: {stdout}"))
            .to_string()
    }

    /// 解开一个归档到指定目录：相对路径 → 内容
    fn unpacked(archive_path: &str, password: &str) -> BTreeMap<String, Vec<u8>> {
        static UNPACK_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = UNPACK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let output_dir = std::env::temp_dir().join(format!(
            "zpack-convertcmd-unpack-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&output_dir);
        archive::extract(
            &ExtractOptions {
                archive_path: archive_path.to_string(),
                output_dir: output_dir.to_string_lossy().into_owned(),
                force: true,
                jobs: 2,
                password: password.to_string(),
                password_resolver: None,
                temp_dir: String::new(),
            },
            None,
        )
        .unwrap();
        fn visit(dir: &Path, root: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, root, files);
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    files.insert(relative, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        visit(&output_dir, &output_dir, &mut files);
        let _ = std::fs::remove_dir_all(&output_dir);
        files
    }

    /// 造一个 zip 源归档（给定顶层条目），返回路径
    fn make_zip(scratch: &ScratchDir, name: &str, junk: bool) -> String {
        let output = scratch.path(name);
        let source_dir = scratch.source_tree();
        let opts = CompressOptions {
            inputs: vec![source_dir.clone()],
            output: output.clone(),
            excludes: Vec::new(),
            level: 6,
            jobs: 2,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        };
        if !junk {
            archive::compress(&opts, None).unwrap();
            return output;
        }
        // 默认垃圾清单里的文件：源归档要真的带着它们，得走「原样收集」——compress 会把它们筛掉
        std::fs::create_dir_all(scratch.path("src/__MACOSX")).unwrap();
        std::fs::write(
            scratch.path("src/__MACOSX/a.txt"),
            "apple double".as_bytes(),
        )
        .unwrap();
        std::fs::write(scratch.path("src/.DS_Store"), "finder".as_bytes()).unwrap();
        std::fs::write(scratch.path("src/.zpackignore"), "sub\n".as_bytes()).unwrap();
        let tasks = archive::collect_all_entries(&[source_dir]).unwrap();
        archive::compress_tasks(
            &CompressOptions {
                password: "pw".to_string(),
                ..opts
            },
            &tasks,
            None,
        )
        .unwrap();
        output
    }

    /// 参数校验：用法、缺值、路径不存在、输出格式白名单、数值旗标
    #[test]
    fn validation() {
        let scratch = ScratchDir::new("validation");
        let source = make_zip(&scratch, "src.zip", false);
        for (args, expected) in [
            (vec![], USAGE_TEXT.to_string()),
            (vec!["--password"], "--password 缺少值".to_string()),
            (
                vec!["x", "--temp-dir"],
                "--temp-dir 缺少值（临时目录路径）".to_string(),
            ),
            (
                vec!["nope.zip"],
                format!("路径不存在：{}", gopath::abs("nope.zip").unwrap()),
            ),
            (
                vec![source.as_str(), scratch.path("out.bin").as_str()],
                UNSUPPORTED_OUTPUT_TEXT.to_string(),
            ),
            (
                vec![source.as_str(), scratch.path("out.rar").as_str()],
                UNSUPPORTED_OUTPUT_TEXT.to_string(),
            ),
            (
                vec![
                    source.as_str(),
                    scratch.path("out.tar").as_str(),
                    "--level",
                    "11",
                ],
                "--level 需要 0-9 的整数，收到: 11".to_string(),
            ),
            (
                vec![
                    source.as_str(),
                    scratch.path("out.tar").as_str(),
                    "--jobs",
                    "0",
                ],
                "--jobs 需要 1-64 的整数，收到: 0".to_string(),
            ),
        ] {
            let (outcome, _) = run(&args);
            assert_eq!(outcome.exit_code, 1, "{args:?}");
            assert_eq!(error_text(&outcome), expected, "{args:?}");
        }
        // 输出与源是同一个路径：先解到中转目录再写回去，照常成功
        let (outcome, _) = run(&[&source]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        assert!(unpacked(&source, "").contains_key("src/a.txt"));
    }

    /// 缺省输出名：源归档同目录下的 <归档基名>.zip——复合扩展名与 `.001` 分卷后缀都剥掉
    #[test]
    fn default_output_names() {
        assert_eq!(default_output_path("/data/a.tar.gz"), "/data/a.zip");
        assert_eq!(default_output_path("/data/a.tgz"), "/data/a.zip");
        assert_eq!(default_output_path("/data/a.tar.xz"), "/data/a.zip");
        assert_eq!(default_output_path("/data/a.tbz2"), "/data/a.zip");
        assert_eq!(default_output_path("/data/a.zip.001"), "/data/a.zip");
        assert_eq!(default_output_path("/data/a.cab"), "/data/a.zip");
        assert_eq!(default_output_path("/data/a.7z"), "/data/a.zip");
        assert_eq!(default_output_path("/data/noext"), "/data/noext.zip");
        assert_eq!(output_format_label("/x/a.TAR.GZ"), "tar.gz");
        assert_eq!(output_format_label("/x/a.tbz2"), "tar.bz2");
        assert_eq!(output_format_label("/x/a.7z"), "7z");
        assert_eq!(output_format_label("/x/a.tgz"), "tar.gz");
        assert_eq!(output_format_label("/x/a.weird.zip"), "zip");
    }

    /// 全链路：zip → tar.gz / tar / tar.xz / tar.zst / tar.bz2 / zip，解回来逐字节一致；
    /// 加密源要密码；仓库里的 7z / rar 夹具也转得出来；中转目录用完即清
    #[test]
    fn round_trips() {
        let scratch = ScratchDir::new("roundtrips");
        let source = make_zip(&scratch, "src.zip", false);
        let expected = unpacked(&source, "");
        assert_eq!(expected.len(), 2);

        for (name, format_label) in [
            ("out.tar.gz", "tar.gz"),
            ("out.tgz", "tar.gz"),
            ("out.tar", "tar"),
            ("out.tar.xz", "tar.xz"),
            ("out.txz", "tar.xz"),
            ("out.tar.zst", "tar.zst"),
            ("out.tar.bz2", "tar.bz2"),
            ("out.tbz2", "tar.bz2"),
            ("out.zip", "zip"),
        ] {
            let output = scratch.path(name);
            let (outcome, logs) = run(&[&source, &output, "--level", "1"]);
            assert_eq!(
                outcome.exit_code,
                0,
                "{name}: {}",
                String::from_utf8_lossy(&outcome.stdout)
            );
            let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
            assert_eq!(
                stdout,
                format!(
                    "{{\"is_success\":true,\"data\":{{\"source\":\"{source}\",\"archive\":\"{output}\",\"format\":\"{format_label}\",\"source_files\":2,\"file_count\":2,\"size_bytes\":{}}}}}\n",
                    std::fs::metadata(&output).unwrap().len()
                ),
                "{name}"
            );
            assert_eq!(unpacked(&output, ""), expected, "{name}");
            assert!(logs.contains(&"读取 src.zip ...".to_string()), "{logs:?}");
            assert!(logs.contains(&format!("写入 {name} ...")), "{logs:?}");
        }

        // 加密的源：不带密码读不了，带对密码转出来是明文归档
        let locked = make_zip(&scratch, "locked.zip", true);
        let output = scratch.path("from-locked.tar.gz");
        let (outcome, _) = run(&[&locked, &output]);
        assert!(error_text(&outcome).starts_with("读取源归档失败"));
        let (outcome, _) = run(&[&locked, &output, "--password", "pw"]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        let restored = unpacked(&output, "");
        assert!(restored.contains_key("src/a.txt"));
        // 原样转换：默认垃圾清单里的文件与规则文件都还在（compress 会把它们筛掉）
        assert!(restored.contains_key("src/.DS_Store"));
        assert!(restored.contains_key("src/__MACOSX/a.txt"));
        assert!(restored.contains_key("src/.zpackignore"));
        assert!(
            restored.contains_key("src/sub/b.bin"),
            "源归档自带的 .zpackignore 不该作用于转换"
        );

        // 仓库夹具：7z → zip，rar → tar.gz（读侧的全部格式都能当源）
        let fixture_dir = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
        let sevenz_output = scratch.path("from-7z.zip");
        let (outcome, _) = run(&[&format!("{fixture_dir}/7z/basic.7z"), &sevenz_output]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        assert!(Path::new(&sevenz_output).exists());
        let rar_output = scratch.path("from-rar.tar.gz");
        let (outcome, _) = run(&[&format!("{fixture_dir}/rar/single-rar5.rar"), &rar_output]);
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        assert!(list_archive(&rar_output, "").is_ok());

        // --temp-dir：中转目录落在指定基址下，用完删干净
        let temp_base = scratch.path("tmp/base");
        let output = scratch.path("with-tmp.zip");
        let (outcome, _) = run(&[&source, &output, "--temp-dir", &temp_base]);
        assert_eq!(outcome.exit_code, 0);
        assert!(Path::new(&temp_base).is_dir(), "--temp-dir 不存在自动建");
        let leftovers: Vec<String> = std::fs::read_dir(&temp_base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(TEMP_DIR_PREFIX))
            .collect();
        assert!(leftovers.is_empty(), "中转目录没清: {leftovers:?}");
    }

    /// 空归档、坏归档、临时目录建不出来：各自的文案，且不留半成品
    #[test]
    fn failure_paths() {
        let scratch = ScratchDir::new("failures");
        let empty_output = scratch.path("empty.zip");
        let empty_dir = scratch.path("empty-dir");
        std::fs::create_dir_all(&empty_dir).unwrap();
        archive::compress(
            &CompressOptions {
                inputs: vec![empty_dir.clone()],
                output: empty_output.clone(),
                excludes: Vec::new(),
                level: 6,
                jobs: 2,
                volume_size: 0,
                password: String::new(),
                comment: String::new(),
                password_resolver: None,
                temp_dir: String::new(),
            },
            None,
        )
        .unwrap();
        let (outcome, _) = run(&[&empty_output, &scratch.path("out.tar")]);
        assert_eq!(error_text(&outcome), "源归档为空，无法转换");

        let garbage = scratch.path("garbage.zip");
        std::fs::write(&garbage, b"not an archive at all").unwrap();
        let (outcome, _) = run(&[&garbage, &scratch.path("out.tar")]);
        let failure = error_text(&outcome);
        assert!(failure.starts_with("读取源归档失败"), "{failure}");
        assert!(
            !Path::new(&scratch.path("out.tar")).exists(),
            "失败不留半成品"
        );

        // 中转目录的基址是个文件：建不出来
        let blocker = scratch.path("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let (outcome, _) = run(&[&garbage, &scratch.path("out2.tar"), "--temp-dir", &blocker]);
        let failure = error_text(&outcome);
        assert!(failure.starts_with("无法创建临时目录"), "{failure}");
    }
}
