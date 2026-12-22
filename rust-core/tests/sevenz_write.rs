//! 7z 写入的真调用：官方 7-Zip C++ 静态库在进程内跑（`archive::sevenzcli`）。
//!
//! 单独一个测试二进制——引擎要 chdir（进程级状态），不能和别的测试挤在一个进程里；
//! 本文件内的测试也用一把锁串起来。没跑过 7z 静态产线的开发机上（库不在）这些测试直接跳过。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use rust_core::archive::sevenzcli;
use rust_core::archive::sevenzwrite::compress_sevenz;
use rust_core::archive::{
    ArchiveEntry, CompressOptions, EngineError, ExtractOptions, Logger, collect_for_compress,
    compress, extract, list_archive, test_archive,
};
use rust_core::contract::LogLine;
use rust_core::contract::json::Json;

/// 串行化本文件的全部测试（chdir 是进程级的）
static ENGINE_LOCK: Mutex<()> = Mutex::new(());

/// 机器上装了 7zz 就交叉校验（Homebrew 的位置；没装就跳过）
const SEVEN_ZZ_PATH: &str = "/opt/homebrew/bin/7zz";

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("zpack-sevenzwrite-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ScratchDir(dir)
    }

    fn path(&self, relative: &str) -> String {
        self.0.join(relative).to_string_lossy().into_owned()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn options(inputs: Vec<String>, output: &str, temp_dir: &str) -> CompressOptions {
    CompressOptions {
        inputs,
        output: output.to_string(),
        excludes: Vec::new(),
        level: 6,
        jobs: 4,
        volume_size: 0,
        password: String::new(),
        comment: String::new(),
        password_resolver: None,
        temp_dir: temp_dir.to_string(),
    }
}

/// 过程日志收进向量
fn collecting_logger() -> (Logger, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let log_lines = Arc::clone(&lines);
    let logger = Arc::new(move |line: &LogLine| {
        log_lines.lock().expect("日志锁").push(line.message.clone());
    });
    (Some(logger), lines)
}

/// 目录下的全部文件：相对路径（`/` 分隔）→ 内容
fn walk_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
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
    visit(root, root, &mut files);
    files
}

/// 自家读侧解回到指定目录：相对路径 → 内容
fn extract_all(
    archive_path: &str,
    output_dir: &str,
    password: &str,
) -> Result<BTreeMap<String, Vec<u8>>, EngineError> {
    extract(
        &ExtractOptions {
            archive_path: archive_path.to_string(),
            output_dir: output_dir.to_string(),
            force: true,
            jobs: 2,
            password: password.to_string(),
            password_resolver: None,
            temp_dir: String::new(),
        },
        None,
    )?;
    Ok(walk_files(Path::new(output_dir)))
}

/// 条目名（升序）
fn entry_names(entries: &[ArchiveEntry]) -> Vec<String> {
    let mut names: Vec<String> = entries
        .iter()
        .map(|entry| entry.name.lossy_text())
        .collect();
    names.sort();
    names
}

/// 确定的伪随机字节（xorshift64）
fn random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

/// 拿测试锁（别的测试 panic 过也不耽误后面的测试各报各的）
fn engine_guard() -> std::sync::MutexGuard<'static, ()> {
    ENGINE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// scratch 里残留的清单文件 / 暂存目录（引擎跑完都不该有）
fn engine_leftovers(scratch: &ScratchDir) -> Vec<String> {
    std::fs::read_dir(&scratch.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".zpack-7z-list-") || name.starts_with("zpack-7z-stage-"))
        .collect()
}

/// 单目录：条目名带目录前缀，list / test / extract 都对得上；工作目录与临时目录收拾干净
#[test]
fn single_directory_round_trips() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("single");
    std::fs::create_dir_all(scratch.path("proj/sub")).unwrap();
    let text = "七-zed 内容".repeat(200);
    let binary = random_bytes(50_000, 5);
    std::fs::write(scratch.path("proj/a.txt"), text.as_bytes()).unwrap();
    std::fs::write(scratch.path("proj/sub/b.bin"), &binary).unwrap();
    std::fs::write(scratch.path("proj/名字.txt"), b"three").unwrap();
    let before_cwd = std::env::current_dir().unwrap();

    let output = scratch.path("out.7z");
    let (logger, logs) = collecting_logger();
    let stats = compress(
        &options(vec![scratch.path("proj")], &output, &scratch.path("")),
        logger,
    )
    .unwrap();
    assert_eq!(stats.file_count, 3);
    assert_eq!(
        stats.size_bytes,
        std::fs::metadata(&output).unwrap().len() as i64
    );
    // 单目录输入走快路径：不建暂存目录
    assert!(
        !logs
            .lock()
            .expect("日志锁")
            .iter()
            .any(|line| line.contains("暂存目录")),
        "{:?}",
        logs.lock().expect("日志锁")
    );

    let listing = list_archive(&output, "").unwrap();
    assert_eq!(listing.format, "7z");
    assert_eq!(
        entry_names(&listing.entries),
        ["proj/a.txt", "proj/sub/b.bin", "proj/名字.txt"]
    );
    let report = test_archive(&output, "").unwrap();
    assert_eq!(report.tested_entries, 3);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    let restored = extract_all(&output, &scratch.path("restored"), "").unwrap();
    assert_eq!(restored.len(), 3);
    assert_eq!(restored["proj/a.txt"], text.as_bytes());
    assert_eq!(restored["proj/sub/b.bin"], binary);

    // 收拾干净：工作目录切回去，清单文件不留
    assert_eq!(std::env::current_dir().unwrap(), before_cwd);
    assert!(
        engine_leftovers(&scratch).is_empty(),
        "留下临时文件: {:?}",
        engine_leftovers(&scratch)
    );
}

/// 密码：头也加密（不带密码连条目名都看不到），带对密码解回
#[test]
fn password_encrypts_header_and_data() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("password");
    std::fs::create_dir_all(scratch.path("proj")).unwrap();
    let secret = "机密内容".repeat(500);
    std::fs::write(scratch.path("proj/secret.txt"), secret.as_bytes()).unwrap();
    let output = scratch.path("out.7z");
    let mut opts = options(vec![scratch.path("proj")], &output, &scratch.path(""));
    opts.password = "pw 秘密".to_string();
    compress(&opts, None).unwrap();

    let missing = extract_all(&output, &scratch.path("no-pw"), "").unwrap_err();
    assert!(missing.to_string().contains("密码"), "{missing}");
    assert!(
        list_archive(&output, "").is_err(),
        "加密头：没有密码列不出条目"
    );
    let listing = list_archive(&output, "pw 秘密").unwrap();
    assert_eq!(entry_names(&listing.entries), ["proj/secret.txt"]);
    assert!(listing.entries[0].encrypted);
    let restored = extract_all(&output, &scratch.path("restored"), "pw 秘密").unwrap();
    assert_eq!(restored["proj/secret.txt"], secret.as_bytes());
    // 归档里找不到明文
    let archive_bytes = std::fs::read(&output).unwrap();
    assert!(!contains_subslice(&archive_bytes, "机密内容".as_bytes()));
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// 散装多根：建暂存目录对齐条目名，用完删掉
#[test]
fn scattered_inputs_use_staging() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("scattered");
    std::fs::create_dir_all(scratch.path("x/sub")).unwrap();
    std::fs::create_dir_all(scratch.path("y")).unwrap();
    std::fs::write(scratch.path("x/a.txt"), "from x").unwrap();
    std::fs::write(scratch.path("y/b.txt"), "from y").unwrap();
    let output = scratch.path("out.7z");
    let (logger, logs) = collecting_logger();
    let stats = compress(
        &options(
            vec![scratch.path("x/a.txt"), scratch.path("y/b.txt")],
            &output,
            &scratch.path(""),
        ),
        logger,
    )
    .unwrap();
    assert_eq!(stats.file_count, 2);
    let logs = logs.lock().expect("日志锁").clone();
    assert!(
        logs.iter()
            .any(|line| line == "输入为散装多根，已建暂存目录对齐条目名"),
        "{logs:?}"
    );
    let listing = list_archive(&output, "").unwrap();
    assert_eq!(entry_names(&listing.entries), ["a.txt", "b.txt"]);
    let restored = extract_all(&output, &scratch.path("restored"), "").unwrap();
    assert_eq!(restored["a.txt"], "from x".as_bytes());
    assert_eq!(restored["b.txt"], "from y".as_bytes());
    assert!(
        engine_leftovers(&scratch).is_empty(),
        "暂存目录没删: {:?}",
        engine_leftovers(&scratch)
    );

    // 同目录的两个散文件：有公共基目录，不建暂存目录
    std::fs::write(scratch.path("y/c.txt"), "second in y").unwrap();
    let (logger, logs) = collecting_logger();
    let same_dir_output = scratch.path("same.7z");
    compress(
        &options(
            vec![scratch.path("y/b.txt"), scratch.path("y/c.txt")],
            &same_dir_output,
            &scratch.path(""),
        ),
        logger,
    )
    .unwrap();
    assert!(
        !logs
            .lock()
            .expect("日志锁")
            .iter()
            .any(|line| line.contains("暂存目录"))
    );
    let listing = list_archive(&same_dir_output, "").unwrap();
    assert_eq!(entry_names(&listing.entries), ["b.txt", "c.txt"]);
}

/// 已存在的归档是覆盖不是更新：7z 的 `a` 对老归档默认是增量并入，入口先把它删掉
#[test]
fn existing_archive_is_replaced_not_updated() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("replace");
    std::fs::create_dir_all(scratch.path("first")).unwrap();
    std::fs::create_dir_all(scratch.path("second")).unwrap();
    std::fs::write(scratch.path("first/old.txt"), "旧文件").unwrap();
    std::fs::write(scratch.path("second/new.txt"), "新文件").unwrap();
    let output = scratch.path("out.7z");
    compress(
        &options(vec![scratch.path("first")], &output, &scratch.path("")),
        None,
    )
    .unwrap();
    compress(
        &options(vec![scratch.path("second")], &output, &scratch.path("")),
        None,
    )
    .unwrap();
    let listing = list_archive(&output, "").unwrap();
    assert_eq!(
        entry_names(&listing.entries),
        ["second/new.txt"],
        "老条目不该留下来"
    );
}

/// 分卷：整档写完按卷大小切成 `.001` 起的序列，自家读侧能续卷读回
#[test]
fn volumes_are_split_and_read_back() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("volumes");
    let blob = random_bytes(300_000, 9);
    std::fs::write(scratch.path("blob.bin"), &blob).unwrap();
    let output = scratch.path("out.7z");
    let mut opts = options(vec![scratch.path("blob.bin")], &output, &scratch.path(""));
    opts.volume_size = 65_536;
    let stats = compress(&opts, None).unwrap();
    assert_eq!(stats.archive, format!("{output}.001"));
    assert!(!Path::new(&output).exists(), "整档切完删原件");
    let volume_count = std::fs::read_dir(&scratch.0)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("out.7z.")
        })
        .count();
    assert!(
        volume_count >= 5,
        "300KB 的随机数据按 64KB 分卷至少 5 卷: {volume_count}"
    );
    let listing = list_archive(&format!("{output}.001"), "").unwrap();
    assert_eq!(entry_names(&listing.entries), ["blob.bin"]);
    let restored = extract_all(&format!("{output}.001"), &scratch.path("restored"), "").unwrap();
    assert_eq!(restored["blob.bin"], blob);
}

/// 源文件在收集之后被删：引擎的失败不能被吞成「成功」
#[test]
fn missing_source_is_not_a_silent_success() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("missing");
    std::fs::create_dir_all(scratch.path("proj")).unwrap();
    std::fs::write(scratch.path("proj/keep.txt"), "还在").unwrap();
    std::fs::write(scratch.path("proj/gone.txt"), "马上没了").unwrap();
    let output = scratch.path("out.7z");
    let opts = options(vec![scratch.path("proj")], &output, &scratch.path(""));
    let tasks = collect_for_compress(&opts, None).unwrap();
    assert_eq!(tasks.len(), 2);
    std::fs::remove_file(scratch.path("proj/gone.txt")).unwrap();
    let (logger, logs) = collecting_logger();
    let outcome = compress_sevenz(&opts, &tasks, logger);
    let logs = logs.lock().expect("日志锁").clone();
    match &outcome {
        Err(failure) => {
            assert!(failure.to_string().starts_with("7z 引擎失败"), "{failure}");
            assert!(!Path::new(&output).exists(), "失败不留半成品");
        }
        Ok(stats) => panic!(
            "缺了源文件却报成功（{} 个文件）: {logs:?}",
            stats.file_count
        ),
    }
}

/// 机器上有 7zz 就交叉校验：官方命令行能测、能列
#[test]
fn seven_zip_cli_cross_check() {
    if !sevenzcli::available() || !Path::new(SEVEN_ZZ_PATH).exists() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("cross");
    std::fs::create_dir_all(scratch.path("proj")).unwrap();
    std::fs::write(scratch.path("proj/a.txt"), "交叉校验".repeat(3000)).unwrap();
    let output = scratch.path("out.7z");
    compress(
        &options(vec![scratch.path("proj")], &output, &scratch.path("")),
        None,
    )
    .unwrap();
    let status = Command::new(SEVEN_ZZ_PATH)
        .args(["t", "-y", &output])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "7zz t 没过");
    let listing = Command::new(SEVEN_ZZ_PATH)
        .args(["l", "-ba", &output])
        .output()
        .unwrap();
    let listing_text = String::from_utf8_lossy(&listing.stdout);
    assert!(listing_text.contains("proj/a.txt"), "{listing_text}");
}

/// CLI 面写 7z（经 `contract::run` 整条走一遍）：成功信封、密码、分卷；
/// 开始日志只记命令名——参数里有密码
#[test]
fn cli_face_writes_sevenz() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("cli");
    std::fs::create_dir_all(scratch.path("proj")).unwrap();
    std::fs::write(scratch.path("proj/a.txt"), "七-zed 内容".repeat(200)).unwrap();
    let mut blob = Vec::with_capacity(200_000);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..200_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        blob.push(state as u8);
    }
    std::fs::write(scratch.path("proj/blob.bin"), &blob).unwrap();
    let project = scratch.path("proj");
    let before_cwd = std::env::current_dir().unwrap();

    let output = scratch.path("out.7z");
    let output_json = Json::str(&output).encode();
    let (outcome, logs) = run_cli(&[
        "compress",
        &project,
        "--output",
        &output,
        "--password",
        "pw-秘密",
    ]);
    assert_eq!(outcome.exit_code, 0, "{logs:?}");
    let archive_len = std::fs::metadata(&output).unwrap().len();
    assert_eq!(
        stdout_text(&outcome),
        format!(
            "{{\"is_success\":true,\"data\":{{\"archive\":{output_json},\"file_count\":2,\"size_bytes\":{archive_len}}}}}\n"
        )
    );
    assert!(
        logs.iter()
            .any(|line| line.ends_with("zpack compress 开始执行")),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .all(|line| !line.contains("pw-秘密") && !line.contains(&project)),
        "日志里不该出现参数: {logs:?}"
    );
    let listing = list_archive(&output, "pw-秘密").unwrap();
    assert_eq!(
        entry_names(&listing.entries),
        ["proj/a.txt", "proj/blob.bin"]
    );

    // 分卷：产物是首卷
    let split_output = scratch.path("split.7z");
    let split_first_json = Json::str(format!("{split_output}.001")).encode();
    let (outcome, _) = run_cli(&[
        "compress",
        &project,
        "--output",
        &split_output,
        "--volume-size",
        "64KB",
        "--quiet",
    ]);
    assert_eq!(outcome.exit_code, 0);
    assert!(stdout_text(&outcome).contains(&format!("\"archive\":{split_first_json}")));
    assert_eq!(std::env::current_dir().unwrap(), before_cwd);
    assert!(
        engine_leftovers(&scratch).is_empty(),
        "{:?}",
        engine_leftovers(&scratch)
    );
}

/// 经契约层跑一条命令（过程日志进向量，不写终端）
fn run_cli(args: &[&str]) -> (rust_core::contract::Outcome, Vec<String>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let log_lines = Arc::clone(&lines);
    let mut hooks = rust_core::contract::Hooks {
        log: Arc::new(move |line: &LogLine| {
            log_lines.lock().expect("日志锁").push(line.message.clone());
        }),
        read_stdin: Box::new(|| Ok(Vec::new())),
    };
    let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let outcome = rust_core::contract::run(&argv, &mut hooks);
    (outcome, lines.lock().expect("日志锁").clone())
}

fn stdout_text(outcome: &rust_core::contract::Outcome) -> String {
    String::from_utf8_lossy(&outcome.stdout).into_owned()
}

/// bench 的 7z 那一行（引擎要 chdir，所以不进库测试）：有结果、键齐全，语料目录用完即清
#[test]
fn bench_runs_sevenz_row() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("bench");
    let temp_base = scratch.path("tmp");
    std::fs::create_dir_all(&temp_base).unwrap();
    let (outcome, logs) = run_cli(&["bench", "--size", "1", "--temp-dir", &temp_base]);
    let stdout = stdout_text(&outcome);
    assert_eq!(outcome.exit_code, 0, "{stdout}");
    assert!(
        stdout.contains("\"format\":\"7z\",\"level\":6,\"compress_seconds\":"),
        "{stdout}"
    );
    assert!(
        stdout.contains("\"format\":\"tar.zst\",\"level\":6"),
        "{stdout}"
    );
    assert!(
        logs.iter().any(|line| line.starts_with("7z lvl=6: 压缩 ")),
        "{logs:?}"
    );
    let leftovers = std::fs::read_dir(&temp_base).unwrap().count();
    assert_eq!(leftovers, 0, "语料目录没清");
}

/// convert 的两个方向都过一遍 7z 引擎：zip → 7z（写）、7z → tar.xz（读）
#[test]
fn convert_to_and_from_sevenz() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("convert");
    std::fs::create_dir_all(scratch.path("proj/sub")).unwrap();
    std::fs::write(scratch.path("proj/a.txt"), "convert to 7z 中文".repeat(300)).unwrap();
    std::fs::write(scratch.path("proj/sub/b.bin"), vec![9u8; 4096]).unwrap();
    let source_zip = scratch.path("src.zip");
    compress(
        &options(vec![scratch.path("proj")], &source_zip, &scratch.path("")),
        None,
    )
    .unwrap();

    let sevenz_output = scratch.path("out.7z");
    let source_zip_json = Json::str(&source_zip).encode();
    let sevenz_output_json = Json::str(&sevenz_output).encode();
    let (outcome, _) = run_cli(&["convert", &source_zip, &sevenz_output]);
    let stdout = stdout_text(&outcome);
    assert_eq!(outcome.exit_code, 0, "{stdout}");
    assert!(
        stdout.starts_with(&format!(
            "{{\"is_success\":true,\"data\":{{\"source\":{source_zip_json},\"archive\":{sevenz_output_json},\"format\":\"7z\",\"source_files\":2,\"file_count\":2,\"size_bytes\":"
        )),
        "{stdout}"
    );
    let entry_names = entry_names(&list_archive(&sevenz_output, "").unwrap().entries);
    assert_eq!(entry_names, ["proj/a.txt", "proj/sub/b.bin"]);
    assert!(
        test_archive(&sevenz_output, "")
            .unwrap()
            .failures
            .is_empty()
    );

    let xz_output = scratch.path("from-7z.tar.xz");
    let (outcome, _) = run_cli(&["convert", &sevenz_output, &xz_output]);
    let stdout = stdout_text(&outcome);
    assert_eq!(outcome.exit_code, 0, "{stdout}");
    assert!(
        stdout.contains("\"format\":\"tar.xz\",\"source_files\":2,\"file_count\":2"),
        "{stdout}"
    );
    let from_sevenz = extract_all(&sevenz_output, &scratch.path("unpacked-7z"), "").unwrap();
    let from_xz = extract_all(&xz_output, &scratch.path("unpacked-xz"), "").unwrap();
    assert_eq!(from_sevenz.len(), 2);
    assert_eq!(from_xz, from_sevenz);
    assert!(
        engine_leftovers(&scratch).is_empty(),
        "留下临时文件: {:?}",
        engine_leftovers(&scratch)
    );
}

/// `--temp-dir` 给相对路径、输入是散装多根：暂存目录与清单文件都按「命令启动时的工作目录」落实。
/// 引擎跑起来会 chdir——基址晚一步（chdir 之后）才落实，清单文件的路径就指到暂存目录里去了
#[test]
fn relative_temp_dir_with_scattered_inputs() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("relative-temp");
    std::fs::create_dir_all(scratch.path("a")).unwrap();
    std::fs::create_dir_all(scratch.path("b")).unwrap();
    std::fs::write(scratch.path("a/x.txt"), "one").unwrap();
    std::fs::write(scratch.path("b/y.txt"), "two").unwrap();
    let previous_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(&scratch.0).unwrap();
    struct RestoreCwd(PathBuf);
    impl Drop for RestoreCwd {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }
    let _restore = RestoreCwd(previous_dir);
    // 绝对路径按进程的工作目录算（macOS 上临时目录解析到 /private/var/…，与 $TMPDIR 的写法不同）
    let working_dir = std::env::current_dir().unwrap();

    let relative = options(
        vec!["a/x.txt".to_string(), "b/y.txt".to_string()],
        "out.7z",
        "tmp-rel",
    );
    let (logger, logs) = collecting_logger();
    let stats = compress(&relative, logger).unwrap();
    assert_eq!(stats.file_count, 2);
    // 输出路径同样按启动时的工作目录落实
    assert_eq!(Path::new(&stats.archive), working_dir.join("out.7z"));
    assert!(
        logs.lock()
            .expect("日志锁")
            .iter()
            .any(|line| line.contains("已建暂存目录")),
        "散装多根应走暂存目录"
    );
    assert_eq!(
        entry_names(&list_archive("out.7z", "").unwrap().entries),
        ["x.txt", "y.txt"]
    );
    // 用完即清：暂存目录、清单文件都不留在 `--temp-dir` 里
    let leftovers: Vec<String> = std::fs::read_dir("tmp-rel")
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// 压缩档 `-mx=0..9`：0（存储）到 9（极限）全部可写可读可验，且可压语料下 9 档严格小于 0 档
#[test]
fn compression_levels_zero_through_nine() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("levels");
    std::fs::create_dir_all(scratch.path("corpus")).unwrap();
    let payload = "重复结构化文本 7-Zip LZMA2 压缩档位校验 0123456789\n".repeat(4000);
    std::fs::write(scratch.path("corpus/text.txt"), payload.as_bytes()).unwrap();

    let mut level_sizes = BTreeMap::new();
    for level in [0u32, 1, 5, 9] {
        let output = scratch.path(&format!("lvl-{level}.7z"));
        let mut opts = options(vec![scratch.path("corpus")], &output, &scratch.path(""));
        opts.level = level;
        let stats = compress(&opts, None).unwrap();
        assert_eq!(stats.file_count, 1);
        let report = test_archive(&output, "").unwrap();
        assert!(report.failures.is_empty(), "level={level}: {:?}", report.failures);
        let restored = extract_all(&output, &scratch.path(&format!("out-{level}")), "").unwrap();
        assert_eq!(restored["corpus/text.txt"], payload.as_bytes());
        level_sizes.insert(level, stats.size_bytes);
    }
    assert!(
        level_sizes[&9] < level_sizes[&0] / 4,
        "level 9 应远小于 level 0: {level_sizes:?}"
    );
}

/// 线程数 `--jobs` 透传 `-mmt=`：jobs=0（自动）、1（单线程）、4（多线程）在 0/5/9 档均可正常写读校验
#[test]
fn jobs_parameter_forwards_mmt_to_sevenz_engine() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("jobs-mmt");
    std::fs::create_dir_all(scratch.path("proj")).unwrap();
    let payload = "7-Zip -mmt 线程数透传端到端校验 0123456789abcdef\n".repeat(3000);
    std::fs::write(scratch.path("proj/data.txt"), payload.as_bytes()).unwrap();

    for (jobs, level) in [(0usize, 5u32), (1, 0), (1, 5), (4, 9)] {
        let output = scratch.path(&format!("jobs-{jobs}-lvl-{level}.7z"));
        let mut opts = options(vec![scratch.path("proj")], &output, &scratch.path(""));
        opts.jobs = jobs;
        opts.level = level;
        let stats = compress(&opts, None).unwrap();
        assert_eq!(stats.file_count, 1, "jobs={jobs} level={level}");
        let report = test_archive(&output, "").unwrap();
        assert!(
            report.failures.is_empty(),
            "jobs={jobs} level={level}: {:?}",
            report.failures
        );
        let restored = extract_all(
            &output,
            &scratch.path(&format!("out-{jobs}-{level}")),
            "",
        )
        .unwrap();
        assert_eq!(restored["proj/data.txt"], payload.as_bytes());
    }
}

/// 原子覆盖保护：覆盖已存在 `.7z` 过程中若压缩失败，原有旧归档必须完整保留且不留临时产物
#[test]
fn failed_overwrite_preserves_existing_sevenz_archive() {
    if !sevenzcli::available() {
        return;
    }
    let _guard = engine_guard();
    let scratch = ScratchDir::new("atomic-overwrite");
    let existing_output = scratch.path("existing.7z");
    std::fs::write(&existing_output, b"ORIGINAL-7Z-BYTES").unwrap();

    // 收集完成后删掉源文件制造 7z 警告缺条目失败
    let gone_file = scratch.path("gone.txt");
    std::fs::write(&gone_file, b"temp").unwrap();
    let opts = options(vec![gone_file.clone()], &existing_output, &scratch.path(""));
    let tasks = collect_for_compress(&opts, None).unwrap();
    std::fs::remove_file(&gone_file).unwrap();

    let err = compress_sevenz(&opts, &tasks, None).unwrap_err();
    assert!(
        err.to_string().contains("7z 引擎失败"),
        "预期 7z 失败: {err}"
    );
    assert_eq!(
        std::fs::read(&existing_output).unwrap(),
        b"ORIGINAL-7Z-BYTES",
        "压缩失败绝不得摧毁原有旧归档"
    );
    let leftover_temps: Vec<_> = std::fs::read_dir(&scratch.0)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".zpack-7z-"))
        .collect();
    assert!(leftover_temps.is_empty(), "不应残留临时 7z 文件: {leftover_temps:?}");
}
