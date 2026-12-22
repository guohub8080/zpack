//! bench 的 CLI 面：`cli/bench.go` 的移植——生成标准语料（可压文本 + 随机数据各半）→
//! 各格式 × 各级别压缩计时 → 解压计时 → 结果 JSON。
//!
//! 比 Go 多做的：多四行基准（tar.zst / tar.zst 并行 / tar.xz / 7z——Go 的 bench 只有
//! zip / tar.gz / tar）；「tar.gz 并行」「tar.zst 并行」这两行是真的并行——Go 的 tar.gz 并行
//! 把 `--jobs 0` 交给一个「>1 才并行」的引擎，测出来和顺序写一样；`--size` 给错了报错
//! （Go 解析失败时悄悄按 50MB 跑）；临时目录建不出来报错（Go 忽略错误，接着往当前目录里
//! 写语料）。
//!
//! 7z 那一行要官方 7-Zip 静态库：库不在（没跑过本平台产线）就没有这一行。
//! 引擎要 chdir（进程级状态），库测试里不跑带 7z 的行——那一行在 `tests/sevenz_write.rs` 里跑。

use std::path::Path;
use std::time::Instant;

use rand::Rng;

use super::compresscmd::resolve_compress_jobs;
use super::{
    RemoveDirOnDrop, apply_temp_dir_flag, cpu_count, make_temp_dir, require_flag_value, trim_space,
};
use crate::archive::sevenzcli;
use crate::archive::{self, CompressOptions, EngineError, ExtractOptions};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::json::Json;

/// `--size` 缺省值（MB）——够显著又不慢
const DEFAULT_SIZE_MB: i64 = 50;

/// `--size` 取值下限（MB）
const MIN_SIZE_MB: i64 = 1;

/// `--size` 取值上限（MB）
const MAX_SIZE_MB: i64 = 2000;

/// 语料目录名前缀
const TEMP_DIR_PREFIX: &str = "zpack-bench-";

/// 语料里的源目录名（归档里的根目录）
const SOURCE_DIR_NAME: &str = "src";

/// 每行解压的落点目录名
const EXTRACT_DIR_NAME: &str = "dest";

/// 每行归档的基名（扩展名随格式）
const ARCHIVE_BASE_NAME: &str = "test";

/// 可压文本的文件名
const TEXT_FILE_NAME: &str = "text.bin";

/// 随机数据的文件名
const RANDOM_FILE_NAME: &str = "random.bin";

/// 可压文本的一行（反复写，写满半份语料）
const TEXT_LINE: &str = "zpack bench 可压缩文本行 0123456789 abcdefghijklmnopqrstuvwxyz\n";

/// 随机数据一块的大小
const RANDOM_CHUNK_BYTES: usize = 1 << 20;

/// 1MB 的字节数（速度的分母）
const BYTES_PER_MB: i64 = 1 << 20;

/// 计时的下限（秒）：Go 遇到 0 秒会算出 +Inf，JSON 都编不出来
const MIN_SECONDS: f64 = 1e-9;

/// 一行基准：格式名（进结果的 format 字段）、归档扩展名、压缩级别、并行度
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BenchRow {
    name: &'static str,
    extension: &'static str,
    level: u32,
    jobs_mode: JobsMode,
}

/// 这一行的 `--jobs`：单线程，或压缩侧缺省（min(核数, 32)）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobsMode {
    Single,
    Default,
}

/// 缺省的基准行：zip 与 tar.gz 各三个级别、tar.gz 并行、tar，再加 Go 没有的 tar.zst（单线程
/// 与并行）、tar.xz 与 7z（库在才有）
fn bench_rows() -> Vec<BenchRow> {
    let mut rows = Vec::new();
    for level in [1, 6, 9] {
        rows.push(BenchRow {
            name: "zip",
            extension: ".zip",
            level,
            jobs_mode: JobsMode::Single,
        });
    }
    for level in [1, 6, 9] {
        rows.push(BenchRow {
            name: "tar.gz",
            extension: ".tar.gz",
            level,
            jobs_mode: JobsMode::Single,
        });
    }
    rows.push(BenchRow {
        name: "tar.gz 并行",
        extension: ".tar.gz",
        level: 6,
        jobs_mode: JobsMode::Default,
    });
    rows.push(BenchRow {
        name: "tar",
        extension: ".tar",
        level: 0,
        jobs_mode: JobsMode::Single,
    });
    for (name, extension) in [("tar.zst", ".tar.zst"), ("tar.xz", ".tar.xz")] {
        rows.push(BenchRow {
            name,
            extension,
            level: 6,
            jobs_mode: JobsMode::Single,
        });
    }
    // tar.zst 多线程压缩（libzstd 按并行度起线程池）：与单线程那一行对照
    rows.push(BenchRow {
        name: "tar.zst 并行",
        extension: ".tar.zst",
        level: 6,
        jobs_mode: JobsMode::Default,
    });
    if sevenzcli::available() {
        rows.push(BenchRow {
            name: "7z",
            extension: ".7z",
            level: 6,
            jobs_mode: JobsMode::Single,
        });
    }
    rows
}

/// `runBench` 的解析结果
struct BenchCliArgs {
    /// `--size`（MB）
    size_mb: i64,
    /// `--temp-dir`；空串 = 系统默认
    temp_dir: String,
}

/// 解析 `--size` 与 `--temp-dir`。带值旗标缺值即报错；未知旗标静默忽略
fn parse_bench_args(command_args: &[String]) -> Result<BenchCliArgs, Outcome> {
    let mut size_mb = DEFAULT_SIZE_MB;
    let arg_count = command_args.len();
    let mut arg_idx = 0;
    while arg_idx < arg_count {
        match command_args[arg_idx].as_str() {
            "--size" => {
                let raw_size = require_flag_value(command_args, arg_idx, "--size 缺少值（MB 数）")?;
                size_mb = match args::parse_int_prefix(&raw_size)
                    .filter(|parsed| (MIN_SIZE_MB..=MAX_SIZE_MB).contains(parsed))
                {
                    Some(parsed) => parsed,
                    None => {
                        return Err(Outcome::error(format!(
                            "--size 需要 {MIN_SIZE_MB}-{MAX_SIZE_MB} 的整数（MB），收到: {raw_size}"
                        )));
                    }
                };
                arg_idx += 1;
            }
            // 值由 apply_temp_dir_flag 统一落实，此处占位跳过
            "--temp-dir" => {
                require_flag_value(command_args, arg_idx, "--temp-dir 缺少值（临时目录路径）")?;
                arg_idx += 1;
            }
            _ => {}
        }
        arg_idx += 1;
    }
    apply_temp_dir_flag(command_args)?;
    let temp_dir = args::flag_value(command_args, "--temp-dir")
        .map(|temp_text| trim_space(&temp_text))
        .unwrap_or_default();
    Ok(BenchCliArgs { size_mb, temp_dir })
}

/// 生成语料：一半可压文本 + 一半随机数据
fn generate_corpus(source_dir: &Path, size_mb: i64) -> Result<(), String> {
    let half_bytes = size_mb as usize * BYTES_PER_MB as usize / 2;
    std::fs::create_dir_all(source_dir)
        .map_err(|create_err| format!("无法创建语料目录: {}", create_err))?;

    let mut text_data = Vec::with_capacity(half_bytes + TEXT_LINE.len());
    while text_data.len() < half_bytes {
        text_data.extend_from_slice(TEXT_LINE.as_bytes());
    }
    std::fs::write(source_dir.join(TEXT_FILE_NAME), &text_data)
        .map_err(|write_err| format!("无法写入语料: {}", write_err))?;

    // 最后一块按需截短：随机数据恰好半份（Go 整块整块地写，语料不是整数 MB 时会多出小半块）
    let mut random_data = Vec::with_capacity(half_bytes);
    let mut random_chunk = vec![0u8; RANDOM_CHUNK_BYTES];
    while random_data.len() < half_bytes {
        rand::rng().fill_bytes(&mut random_chunk);
        let remaining = half_bytes - random_data.len();
        random_data.extend_from_slice(&random_chunk[..remaining.min(RANDOM_CHUNK_BYTES)]);
    }
    std::fs::write(source_dir.join(RANDOM_FILE_NAME), &random_data)
        .map_err(|write_err| format!("无法写入语料: {}", write_err))?;
    Ok(())
}

/// 一行基准的结果
struct RowResult {
    compress_seconds: f64,
    decompress_seconds: f64,
    compressed_bytes: i64,
}

/// 跑一行：压缩计时 → 解压计时 → 清掉本行的归档与解压落点。压缩失败记一条日志，这一行没有结果
fn run_bench_row(
    row: BenchRow,
    source_dir: &Path,
    work_dir: &Path,
    hooks: &Hooks,
) -> Option<RowResult> {
    let archive_path = work_dir.join(format!("{ARCHIVE_BASE_NAME}{}", row.extension));
    let jobs = match row.jobs_mode {
        JobsMode::Single => 1,
        JobsMode::Default => resolve_compress_jobs("", false).ok()?,
    };
    let compress_start = Instant::now();
    let compressed = archive::compress(
        &CompressOptions {
            inputs: vec![source_dir.to_string_lossy().into_owned()],
            output: archive_path.to_string_lossy().into_owned(),
            excludes: Vec::new(),
            level: row.level,
            jobs,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        },
        None,
    );
    let compress_seconds = compress_start.elapsed().as_secs_f64().max(MIN_SECONDS);
    let compressed = match compressed {
        Ok(compressed) => compressed,
        Err(EngineError::Message(error_text)) => {
            hooks.logf(format!(
                "{} lvl={} 压缩失败: {error_text}",
                row.name, row.level
            ));
            return None;
        }
        Err(EngineError::Cancelled) => {
            hooks.logf(format!(
                "{} lvl={} 压缩失败: 操作已被用户取消",
                row.name, row.level
            ));
            return None;
        }
    };

    let extract_dir = work_dir.join(EXTRACT_DIR_NAME);
    let _ = std::fs::create_dir_all(&extract_dir);
    let extract_start = Instant::now();
    let extracted = archive::extract(
        &ExtractOptions {
            archive_path: archive_path.to_string_lossy().into_owned(),
            output_dir: extract_dir.to_string_lossy().into_owned(),
            force: true,
            jobs: super::archivecmd::default_extract_jobs() as usize,
            password: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        },
        None,
    );
    let decompress_seconds = extract_start.elapsed().as_secs_f64().max(MIN_SECONDS);
    let _ = std::fs::remove_dir_all(&extract_dir);
    let _ = std::fs::remove_file(&archive_path);
    // 解压失败不影响这一行的比值数据，但要说一声：自己刚写出的归档自己解不开，是 bug
    if let Err(extract_err) = extracted {
        let reason = match extract_err {
            EngineError::Message(error_text) => error_text,
            EngineError::Cancelled => "操作已被用户取消".to_string(),
        };
        hooks.logf(format!("{} lvl={} 解压失败: {reason}", row.name, row.level));
    }

    Some(RowResult {
        compress_seconds,
        decompress_seconds,
        compressed_bytes: compressed.size_bytes,
    })
}

/// 基准编排：参数 → 语料目录 → 生成语料 → 逐行计时 → 结果 JSON
fn bench(command_args: &[String], hooks: &Hooks, rows: Vec<BenchRow>) -> Outcome {
    let cli_args = match parse_bench_args(command_args) {
        Ok(cli_args) => cli_args,
        Err(parse_outcome) => return parse_outcome,
    };
    let work_dir = match make_temp_dir(&cli_args.temp_dir, TEMP_DIR_PREFIX) {
        Ok(work_dir) => work_dir,
        Err(temp_err) => return Outcome::error(format!("无法创建临时目录: {temp_err}")),
    };
    let _cleanup = RemoveDirOnDrop(work_dir.clone());

    hooks.logf(format!(
        "生成 {}MB 测试语料（50% 可压 + 50% 随机）...",
        cli_args.size_mb
    ));
    let source_dir = work_dir.join(SOURCE_DIR_NAME);
    if let Err(corpus_err) = generate_corpus(&source_dir, cli_args.size_mb) {
        return Outcome::error(corpus_err);
    }

    let original_bytes = cli_args.size_mb << 20;
    let mut results = Vec::new();
    for row in rows {
        let Some(row_result) = run_bench_row(row, &source_dir, &work_dir, hooks) else {
            continue;
        };
        let compress_mbps =
            original_bytes as f64 / BYTES_PER_MB as f64 / row_result.compress_seconds;
        let decompress_mbps =
            original_bytes as f64 / BYTES_PER_MB as f64 / row_result.decompress_seconds;
        let ratio = row_result.compressed_bytes as f64 / original_bytes as f64;
        hooks.logf(format!(
            "{} lvl={}: 压缩 {compress_mbps:.1}MB/s ({:.2}s) 解压 {decompress_mbps:.1}MB/s ({:.2}s) 比值 {:.2}%",
            row.name,
            row.level,
            row_result.compress_seconds,
            row_result.decompress_seconds,
            ratio * 100.0
        ));
        results.push(Json::object(vec![
            ("format", Json::str(row.name)),
            ("level", Json::Int(row.level as i64)),
            ("compress_seconds", Json::Float(row_result.compress_seconds)),
            ("compress_mbps", Json::Float(compress_mbps)),
            (
                "decompress_seconds",
                Json::Float(row_result.decompress_seconds),
            ),
            ("decompress_mbps", Json::Float(decompress_mbps)),
            ("original_bytes", Json::Int(original_bytes)),
            ("compressed_bytes", Json::Int(row_result.compressed_bytes)),
            ("ratio", Json::Float(ratio)),
        ]));
    }

    Outcome::success_json(&Json::object(vec![
        ("data_size_mb", Json::Int(cli_args.size_mb)),
        ("cpu_cores", Json::Int(cpu_count() as i64)),
        ("results", Json::Array(results)),
    ]))
}

/// `bench` 命令入口：解析 argv → 缺省的基准行
pub fn run_bench(command_args: &[String], hooks: &Hooks) -> Outcome {
    bench(command_args, hooks, bench_rows())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::contract::LogLine;

    /// 库测试里只跑最快的两行（不碰 7z 引擎——它要 chdir）
    fn fast_rows() -> Vec<BenchRow> {
        vec![
            BenchRow {
                name: "zip",
                extension: ".zip",
                level: 1,
                jobs_mode: JobsMode::Single,
            },
            BenchRow {
                name: "tar",
                extension: ".tar",
                level: 0,
                jobs_mode: JobsMode::Single,
            },
        ]
    }

    /// 跑一条命令：过程日志收进向量
    fn run(args: &[&str], rows: Vec<BenchRow>) -> (Outcome, Vec<String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log_lines = Arc::clone(&lines);
        let hooks = Hooks {
            log: Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let outcome = bench(&argv, &hooks, rows);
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

    /// 取结果 JSON 里某一行某个数值字段（行按 format 名定位）
    fn field_after_row(stdout: &str, row_name: &str, field: &str) -> f64 {
        let row_start = format!("{{\"format\":\"{row_name}\",\"level\":");
        let row_text = stdout.split_once(&row_start).expect("有这一行").1;
        let field_text = row_text
            .split_once(&format!("\"{field}\":"))
            .expect("有这个字段")
            .1;
        let value_len = field_text
            .find(|character: char| !character.is_ascii_digit() && !"+-.e".contains(character))
            .unwrap_or(field_text.len());
        field_text[..value_len].parse().expect("数值字段")
    }

    /// 当前目录下的条目名（查有没有语料漏到外面）
    fn cwd_names() -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(".")
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// `--size` 与 `--temp-dir` 的校验：缺值、非数字、越界
    #[test]
    fn size_validation() {
        for (args, expected) in [
            (vec!["--size"], "--size 缺少值（MB 数）".to_string()),
            (
                vec!["--temp-dir"],
                "--temp-dir 缺少值（临时目录路径）".to_string(),
            ),
            (
                vec!["--size", "0"],
                "--size 需要 1-2000 的整数（MB），收到: 0".to_string(),
            ),
            (
                vec!["--size", "2001"],
                "--size 需要 1-2000 的整数（MB），收到: 2001".to_string(),
            ),
            (
                vec!["--size", "abc"],
                "--size 需要 1-2000 的整数（MB），收到: abc".to_string(),
            ),
            (
                vec!["--size", "-5"],
                "--size 需要 1-2000 的整数（MB），收到: -5".to_string(),
            ),
        ] {
            let (outcome, _) = run(&args, Vec::new());
            assert_eq!(outcome.exit_code, 1, "{args:?}");
            assert_eq!(error_text(&outcome), expected, "{args:?}");
        }
        // 临时目录的基址是个文件：建不出来就报错，不往当前目录里写
        let blocker =
            std::env::temp_dir().join(format!("zpack-benchcmd-blocker-{}", std::process::id()));
        std::fs::write(&blocker, b"x").unwrap();
        let (outcome, _) = run(&["--temp-dir", blocker.to_str().unwrap()], Vec::new());
        let _ = std::fs::remove_file(&blocker);
        assert_eq!(outcome.exit_code, 1);
        assert!(error_text(&outcome).starts_with("无法创建临时目录"));
    }

    /// 小语料全链路：每行都有结果、键序与 Go 的结构体一致、语料目录用完即清、当前目录不多东西
    #[test]
    fn small_run_reports_every_row() {
        let temp_base =
            std::env::temp_dir().join(format!("zpack-benchcmd-tmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_base);
        let names_before = cwd_names();
        let (outcome, logs) = run(
            &["--size", "1", "--temp-dir", temp_base.to_str().unwrap()],
            fast_rows(),
        );
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&outcome.stdout)
        );
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        assert!(
            stdout.starts_with(&format!(
                "{{\"is_success\":true,\"data\":{{\"data_size_mb\":1,\"cpu_cores\":{},\"results\":[",
                cpu_count()
            )),
            "{stdout}"
        );
        for (row_name, row_level) in [("zip", 1), ("tar", 0)] {
            assert!(
                stdout.contains(&format!(
                    "{{\"format\":\"{row_name}\",\"level\":{row_level},\"compress_seconds\":"
                )),
                "{stdout}"
            );
            assert!(
                stdout.contains(r#""original_bytes":1048576,"compressed_bytes":"#),
                "{stdout}"
            );
        }
        assert!(stdout.ends_with("]}}\n"), "{stdout}");
        // 语料一半可压一半随机：zip 1 级压到五成多一点，tar（不压）比原始略大；速度是正的有限数
        let zip_ratio = field_after_row(&stdout, "zip", "ratio");
        assert!((0.4..0.7).contains(&zip_ratio), "zip 比值 {zip_ratio}");
        let tar_ratio = field_after_row(&stdout, "tar", "ratio");
        assert!((0.99..1.02).contains(&tar_ratio), "tar 比值 {tar_ratio}");
        for row_name in ["zip", "tar"] {
            for field in [
                "compress_seconds",
                "compress_mbps",
                "decompress_seconds",
                "decompress_mbps",
            ] {
                let value = field_after_row(&stdout, row_name, field);
                assert!(
                    value.is_finite() && value > 0.0,
                    "{row_name} {field} = {value}"
                );
            }
            assert!(field_after_row(&stdout, row_name, "compressed_bytes") >= 1.0);
        }

        assert!(logs[0].starts_with("生成 1MB 测试语料"), "{logs:?}");
        assert!(
            logs.iter()
                .any(|line| line.starts_with("zip lvl=1: 压缩 ") && line.contains(" 比值 ")),
            "{logs:?}"
        );
        assert!(
            logs.iter().any(|line| line.starts_with("tar lvl=0: 压缩 ")),
            "{logs:?}"
        );

        let leftovers: Vec<String> = std::fs::read_dir(&temp_base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(leftovers.is_empty(), "语料目录没清: {leftovers:?}");
        assert_eq!(cwd_names(), names_before, "当前目录多了东西");
    }

    /// 缺省基准行逐行跑一遍（7z 行除外——它要 chdir，在 `tests/sevenz_write.rs` 里跑）：
    /// 每一行都有结果，自己刚写出的归档自己必须解得开。P0 回归：`zip lvl=1` 压随机大文件
    /// 曾产出损坏流（日志里出现「解压失败」），`tar.gz` 单流写满约 2.4MB 后曾因缓冲翻倍
    /// 申请 64GiB 直接崩溃——语料取 4MB，单流 tar.gz 越过那条线
    #[test]
    fn every_default_row_round_trips_cleanly() {
        let temp_base =
            std::env::temp_dir().join(format!("zpack-benchcmd-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_base);
        let rows: Vec<BenchRow> = bench_rows()
            .into_iter()
            .filter(|row| row.name != "7z")
            .collect();
        let (outcome, logs) = run(
            &["--size", "4", "--temp-dir", temp_base.to_str().unwrap()],
            rows,
        );
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        assert_eq!(outcome.exit_code, 0, "{stdout}");
        for row in bench_rows().into_iter().filter(|row| row.name != "7z") {
            assert!(
                stdout.contains(&format!(
                    "{{\"format\":\"{}\",\"level\":{},",
                    row.name, row.level
                )),
                "缺 {row:?} 这一行: {stdout}"
            );
        }
        for (row_name, row_level) in [("zip", 1), ("tar.gz", 6)] {
            assert!(
                logs.iter()
                    .any(|line| line.starts_with(&format!("{row_name} lvl={row_level}: 压缩 "))),
                "{logs:?}"
            );
        }
        assert!(
            logs.iter()
                .all(|line| !line.contains("解压失败") && !line.contains("压缩失败")),
            "自己写出的归档自己解不开: {logs:?}"
        );
        let leftovers: Vec<String> = std::fs::read_dir(&temp_base)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "语料目录没清: {leftovers:?}");
    }

    /// 缺省的基准行：Go 的八行在前，多出来的是 tar.zst（单线程 / 并行）、tar.xz 与（库在才有）7z
    #[test]
    fn default_rows() {
        let names: Vec<&str> = bench_rows().iter().map(|row| row.name).collect();
        assert_eq!(
            names[..8],
            [
                "zip",
                "zip",
                "zip",
                "tar.gz",
                "tar.gz",
                "tar.gz",
                "tar.gz 并行",
                "tar"
            ]
        );
        let levels: Vec<u32> = bench_rows().iter().map(|row| row.level).collect();
        assert_eq!(levels[..8], [1, 6, 9, 1, 6, 9, 6, 0]);
        assert!(names.contains(&"tar.zst") && names.contains(&"tar.xz"));
        assert_eq!(names.contains(&"7z"), sevenzcli::available());
        assert_eq!(
            names.len(),
            if sevenzcli::available() { 12 } else { 11 },
            "{names:?}"
        );
        // 「tar.gz 并行」与「tar.zst 并行」两行拿压缩侧的缺省并行度，其余都是单线程
        let parallel_rows: Vec<BenchRow> = bench_rows()
            .into_iter()
            .filter(|row| row.jobs_mode == JobsMode::Default)
            .collect();
        assert_eq!(parallel_rows.len(), 2);
        assert_eq!(parallel_rows[0].name, "tar.gz 并行");
        assert_eq!(parallel_rows[1].name, "tar.zst 并行");
        // 缺省并行度：min(核数, 32)——16~28 线程的桌面 CPU 缺省跑满
        assert_eq!(
            resolve_compress_jobs("", false).unwrap(),
            cpu_count().min(32)
        );
    }

    /// 语料：两个文件各占一半，文本可压、随机不可压
    #[test]
    fn corpus_shape() {
        let dir =
            std::env::temp_dir().join(format!("zpack-benchcmd-corpus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        generate_corpus(&dir, 3).unwrap();
        let text_data = std::fs::read(dir.join(TEXT_FILE_NAME)).unwrap();
        let random_data = std::fs::read(dir.join(RANDOM_FILE_NAME)).unwrap();
        // 文本整行整行地写（到半份为止，最多多出一行）；随机数据恰好半份
        let half_bytes = 3 * 512 * 1024;
        assert!((half_bytes..half_bytes + TEXT_LINE.len()).contains(&text_data.len()));
        assert_eq!(random_data.len(), half_bytes);
        assert!(text_data.starts_with(TEXT_LINE.as_bytes()));
        assert!(text_data.ends_with(TEXT_LINE.as_bytes()));
        // 确实是随机数据：第二块与第一块不同、可压文本一遍遍重复
        let tail_start = random_data.len() - RANDOM_CHUNK_BYTES;
        assert_ne!(
            &random_data[..RANDOM_CHUNK_BYTES],
            &random_data[tail_start..]
        );
        let _ = std::fs::remove_dir_all(&dir);
        // 半份不足一块（1MB 的语料）：随机数据截到半份，不多写
        generate_corpus(&dir, 1).unwrap();
        assert_eq!(
            std::fs::metadata(dir.join(RANDOM_FILE_NAME)).unwrap().len(),
            512 * 1024
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
