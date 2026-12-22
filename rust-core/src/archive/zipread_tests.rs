//! zip 读取管线的单测：夹具是手工拼的全 Store zip（条目名可以是任意字节——
//! zip crate 的写入器只收合法 UTF-8 名）与 `core/testdata` 里的加密样本。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::archive::{PasswordTable, extract};
use crate::contract::LogLine;

/// DOS 日期 1980-01-01（0 会被当成无效日期）
const DOS_DATE_EPOCH: u16 = 0x21;

/// 压缩样本的密码（`verify/verify.sh` 同款）
const FIXTURE_PASSWORD: &str = "SECRET";

/// 手工拼的 zip 条目
struct RawEntry {
    name: Vec<u8>,
    data: Vec<u8>,
    /// 通用位标志（bit 11 = UTF-8 名）
    utf8_name: bool,
    /// 「版本制作方」高字节：3 = Unix（外部属性高 16 位当权限位），0 = DOS
    creator_system: u8,
    external_attributes: u32,
}

impl RawEntry {
    fn file(name: &[u8], data: &[u8]) -> Self {
        RawEntry {
            name: name.to_vec(),
            data: data.to_vec(),
            utf8_name: false,
            creator_system: 0,
            external_attributes: 0,
        }
    }

    /// 带 Unix 权限位的条目
    fn unix_file(name: &[u8], data: &[u8], mode: u32) -> Self {
        RawEntry {
            creator_system: 3,
            external_attributes: mode << 16,
            ..RawEntry::file(name, data)
        }
    }
}

/// 手工拼一个全 Store 的 zip
fn build_stored_zip(entries: &[RawEntry]) -> Vec<u8> {
    let mut archive_bytes = Vec::new();
    let mut central_bytes = Vec::new();
    for entry in entries {
        let local_offset = archive_bytes.len() as u32;
        let data_crc = crc32fast::hash(&entry.data);
        let data_len = entry.data.len() as u32;
        let flags = if entry.utf8_name { UTF8_FLAG_MASK } else { 0 };
        let name_len = entry.name.len() as u16;

        // 本地头：签名、版本、标志、方法、时间、日期、CRC、压缩尺寸、原始尺寸、名长、extra 长
        archive_bytes.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        for header_word in [20u16, flags, 0, 0, DOS_DATE_EPOCH] {
            archive_bytes.extend_from_slice(&header_word.to_le_bytes());
        }
        for header_dword in [data_crc, data_len, data_len] {
            archive_bytes.extend_from_slice(&header_dword.to_le_bytes());
        }
        archive_bytes.extend_from_slice(&name_len.to_le_bytes());
        archive_bytes.extend_from_slice(&0u16.to_le_bytes());
        archive_bytes.extend_from_slice(&entry.name);
        archive_bytes.extend_from_slice(&entry.data);

        // 中央目录头：签名、版本制作方、版本需要、标志、方法、时间、日期、CRC、两个尺寸、
        // 名长、extra 长、注释长、磁盘号、内部属性、外部属性、本地头偏移
        central_bytes.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central_bytes
            .extend_from_slice(&((u16::from(entry.creator_system) << 8) | 20).to_le_bytes());
        for header_word in [20u16, flags, 0, 0, DOS_DATE_EPOCH] {
            central_bytes.extend_from_slice(&header_word.to_le_bytes());
        }
        for header_dword in [data_crc, data_len, data_len] {
            central_bytes.extend_from_slice(&header_dword.to_le_bytes());
        }
        for header_word in [name_len, 0, 0, 0, 0] {
            central_bytes.extend_from_slice(&header_word.to_le_bytes());
        }
        central_bytes.extend_from_slice(&entry.external_attributes.to_le_bytes());
        central_bytes.extend_from_slice(&local_offset.to_le_bytes());
        central_bytes.extend_from_slice(&entry.name);
    }
    // 尾部记录：签名、磁盘号、中央目录所在磁盘、两处条目数、中央目录尺寸与偏移、注释长
    let central_offset = archive_bytes.len() as u32;
    archive_bytes.extend_from_slice(&central_bytes);
    archive_bytes.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    for record_word in [0u16, 0, entries.len() as u16, entries.len() as u16] {
        archive_bytes.extend_from_slice(&record_word.to_le_bytes());
    }
    archive_bytes.extend_from_slice(&(central_bytes.len() as u32).to_le_bytes());
    archive_bytes.extend_from_slice(&central_offset.to_le_bytes());
    archive_bytes.extend_from_slice(&0u16.to_le_bytes());
    archive_bytes
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zpack-zipread-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn write_archive(dir: &Path, file_name: &str, archive_bytes: &[u8]) -> String {
    std::fs::write(dir.join(file_name), archive_bytes).expect("写夹具");
    dir.join(file_name).to_string_lossy().into_owned()
}

fn options(archive_path: &str, output_dir: &str) -> ExtractOptions {
    ExtractOptions {
        archive_path: archive_path.to_string(),
        output_dir: output_dir.to_string(),
        force: false,
        jobs: 3,
        password: String::new(),
        password_resolver: None,
        temp_dir: String::new(),
    }
}

/// 收过程日志的出口
fn capture_log() -> (LogSink, Arc<Mutex<Vec<String>>>) {
    let log_lines = Arc::new(Mutex::new(Vec::new()));
    let log: LogSink = {
        let log_lines = Arc::clone(&log_lines);
        Arc::new(move |log_line: &LogLine| {
            log_lines
                .lock()
                .expect("日志锁")
                .push(log_line.message.clone())
        })
    };
    (log, log_lines)
}

fn read_text(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|read_err| panic!("读 {path}: {read_err}"))
}

/// 普通条目 + 目录条目 + 权限位：内容、计数、落盘权限都对
#[test]
fn plain_zip_extracts() {
    let dir = temp_dir("plain");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = write_archive(
        &dir,
        "plain.zip",
        &build_stored_zip(&[
            RawEntry::file(b"root/", b""),
            RawEntry::unix_file(b"root/a.txt", b"alpha", 0o600),
            RawEntry::file(b"root/sub/b.txt", b"beta!"),
            RawEntry::file(b"root/./dot.txt", b"dot"),
        ]),
    );
    let stats = extract_zip(
        &ArchiveSource::open_extract_source(&archive_path).unwrap(),
        &options(&archive_path, &output_dir),
        None,
    )
    .unwrap();
    assert_eq!(
        stats,
        ExtractStats {
            output: output_dir.clone(),
            file_count: 3,
            size_bytes: 13,
            skipped: 0,
        }
    );
    assert_eq!(read_text(&format!("{output_dir}/root/a.txt")), "alpha");
    assert_eq!(read_text(&format!("{output_dir}/root/sub/b.txt")), "beta!");
    // 根占位的 `.` 条目跳过；`./` 归一
    assert_eq!(read_text(&format!("{output_dir}/root/dot.txt")), "dot");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(format!("{output_dir}/root/a.txt"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 缺省跳过已存在（计数 + 日志），force 截断重写
#[test]
fn skip_and_force_semantics() {
    let dir = temp_dir("skip");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = write_archive(
        &dir,
        "skip.zip",
        &build_stored_zip(&[
            RawEntry::file(b"root/a.txt", b"first"),
            RawEntry::file(b"root/b.txt", b"second"),
        ]),
    );
    let source = ArchiveSource::open_extract_source(&archive_path).unwrap();
    extract_zip(&source, &options(&archive_path, &output_dir), None).unwrap();

    // 改动其中一个再解：两个都已存在，原样保留
    std::fs::write(format!("{output_dir}/root/a.txt"), "edited").unwrap();
    let (log, log_lines) = capture_log();
    let mut skip_options = options(&archive_path, &output_dir);
    skip_options.jobs = 1;
    let stats = extract_zip(&source, &skip_options, Some(log)).unwrap();
    assert_eq!(
        (stats.file_count, stats.size_bytes, stats.skipped),
        (0, 0, 2)
    );
    assert_eq!(read_text(&format!("{output_dir}/root/a.txt")), "edited");
    let logged = log_lines.lock().expect("日志锁").clone();
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(
        logged.iter().all(|line| line.starts_with("跳过已存在: ")),
        "{logged:?}"
    );

    // force：两个都重写
    let mut force_options = options(&archive_path, &output_dir);
    force_options.force = true;
    let stats = extract_zip(&source, &force_options, None).unwrap();
    assert_eq!(
        (stats.file_count, stats.size_bytes, stats.skipped),
        (2, 11, 0)
    );
    assert_eq!(read_text(&format!("{output_dir}/root/a.txt")), "first");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 路径穿越 / 绝对路径 / 盘符：先全验后动工，一个字节都不落盘
#[test]
fn unsafe_paths_rejected_before_writing() {
    let dir = temp_dir("unsafe");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    for (file_name, entries) in [
        (
            "dotdot.zip",
            vec![
                RawEntry::file(b"ok.txt", b"x"),
                RawEntry::file(b"../evil.txt", b"evil"),
            ],
        ),
        ("absolute.zip", vec![RawEntry::file(b"/etc/evil", b"evil")]),
        ("drive.zip", vec![RawEntry::file(b"C:/win/evil", b"evil")]),
        (
            "backslash.zip",
            vec![RawEntry::file(b"ok\\..\\..\\evil", b"evil")],
        ),
    ] {
        let archive_path = write_archive(&dir, file_name, &build_stored_zip(&entries));
        let stats = extract(&options(&archive_path, &output_dir), None).unwrap_err();
        assert!(
            stats.to_string().starts_with("归档含不安全路径: "),
            "{file_name}: {stats}"
        );
        assert!(!Path::new(&output_dir).exists(), "{file_name} 不该落盘");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 不带 UTF-8 标志的 GBK 名：解码后落盘，并留一行过程日志
#[test]
fn gbk_name_repaired() {
    let dir = temp_dir("gbk");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = write_archive(
        &dir,
        "gbk.zip",
        &build_stored_zip(&[RawEntry::file(
            &[0xd6, 0xd0, 0xce, 0xc4, 0x2e, 0x74, 0x78, 0x74],
            b"nei rong",
        )]),
    );
    let (log, log_lines) = capture_log();
    let stats = extract(&options(&archive_path, &output_dir), Some(log)).unwrap();
    assert_eq!(stats.file_count, 1);
    // 显式输出目录直接落进去，不包基名目录
    assert_eq!(read_text(&format!("{output_dir}/中文.txt")), "nei rong");
    let logged = log_lines.lock().expect("日志锁").clone();
    assert_eq!(
        logged,
        vec!["条目名按 GBK 解码: \"\\xd6\\xd0\\xce\\xc4.txt\" -> \"中文.txt\"".to_string()]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 重名拒绝：归一后同名的两条，以及原始名完全相同的两条
#[test]
fn duplicate_names_rejected() {
    let dir = temp_dir("dup");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let same_clean = write_archive(
        &dir,
        "clean.zip",
        &build_stored_zip(&[
            RawEntry::file(b"a//b.txt", b"one"),
            RawEntry::file(b"a/b.txt", b"two"),
        ]),
    );
    assert_eq!(
        extract(&options(&same_clean, &output_dir), None)
            .unwrap_err()
            .to_string(),
        "归档含重复条目名: a/b.txt"
    );
    let same_raw = write_archive(
        &dir,
        "raw.zip",
        &build_stored_zip(&[
            RawEntry::file(b"dup.txt", b"one"),
            RawEntry::file(b"dup.txt", b"two"),
        ]),
    );
    assert_eq!(
        extract(&options(&same_raw, &output_dir), None)
            .unwrap_err()
            .to_string(),
        "归档含重复条目名: dup.txt"
    );
    // 目录条目重名不算
    let dir_twice = write_archive(
        &dir,
        "dirs.zip",
        &build_stored_zip(&[
            RawEntry::file(b"root/", b""),
            RawEntry::file(b"root/", b""),
            RawEntry::file(b"root/a.txt", b"a"),
        ]),
    );
    assert_eq!(
        extract(&options(&dir_twice, &output_dir), None)
            .unwrap()
            .file_count,
        1
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 列表：GBK 修复、归一、目录与加密标记
#[test]
fn list_zip_entries() {
    let dir = temp_dir("list");
    let archive_path = write_archive(
        &dir,
        "list.zip",
        &build_stored_zip(&[
            RawEntry::file(b"dir//sub/../", b""),
            RawEntry::file(&[0xd6, 0xd0, 0x2e, 0x74, 0x78, 0x74], b"12345"),
            RawEntry::file(b"plain.txt", b"abc"),
        ]),
    );
    let listing = list_zip(&ArchiveSource::open_extract_source(&archive_path).unwrap()).unwrap();
    let names: Vec<String> = listing
        .entries
        .iter()
        .map(|entry| entry.name.lossy_text())
        .collect();
    assert_eq!(
        names,
        vec![
            "dir".to_string(),
            "中.txt".to_string(),
            "plain.txt".to_string()
        ]
    );
    let sizes: Vec<(i64, i64, bool, bool)> = listing
        .entries
        .iter()
        .map(|entry| {
            (
                entry.size,
                entry.compressed_size,
                entry.is_dir,
                entry.encrypted,
            )
        })
        .collect();
    assert_eq!(
        sizes,
        vec![
            (0, 0, true, false),
            (5, 5, false, false),
            (3, 3, false, false)
        ]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 原始名完全相同的条目：`list` 逐条列出中央目录记录（不并成一条），尺寸各算各的
#[test]
fn duplicate_raw_names_are_all_listed() {
    let dir = temp_dir("dup-list");
    let archive_path = write_archive(
        &dir,
        "dup.zip",
        &build_stored_zip(&[
            RawEntry::file(b"dup.txt", b"one"),
            RawEntry::unix_file(b"dup.txt", b"second!", 0o600),
            RawEntry::file(b"other/", b""),
        ]),
    );
    let listing = list_zip(&ArchiveSource::open_extract_source(&archive_path).unwrap()).unwrap();
    let listed: Vec<(String, i64, i64, bool)> = listing
        .entries
        .iter()
        .map(|entry| {
            (
                entry.name.lossy_text(),
                entry.size,
                entry.compressed_size,
                entry.is_dir,
            )
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            ("dup.txt".to_string(), 3, 3, false),
            ("dup.txt".to_string(), 7, 7, false),
            ("other".to_string(), 0, 0, true),
        ]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 原始记录的字段解析：zip64 的真实尺寸在扩展字段里（只有写着哨兵值的尺寸才出现）
#[test]
fn raw_record_reads_zip64_sizes() {
    let mut header = [0u8; CENTRAL_DIRECTORY_HEADER_LEN];
    header[..4].copy_from_slice(&CENTRAL_DIRECTORY_SIGNATURE);
    header[VERSION_MADE_BY_OFFSET + 1] = UNIX_SYSTEM_CODE;
    // bit 0 加密、bit 11 UTF-8 名
    header[FLAGS_OFFSET..FLAGS_OFFSET + 2].copy_from_slice(&0x0801u16.to_le_bytes());
    header[COMPRESSED_SIZE_OFFSET..COMPRESSED_SIZE_OFFSET + 4]
        .copy_from_slice(&ZIP64_SIZE_SENTINEL.to_le_bytes());
    header[UNCOMPRESSED_SIZE_OFFSET..UNCOMPRESSED_SIZE_OFFSET + 4]
        .copy_from_slice(&12_345u32.to_le_bytes());
    header[EXTERNAL_ATTRIBUTES_OFFSET..EXTERNAL_ATTRIBUTES_OFFSET + 4]
        .copy_from_slice(&(0o100_644u32 << 16).to_le_bytes());

    let mut only_compressed = Vec::new();
    only_compressed.extend_from_slice(&ZIP64_EXTRA_FIELD_ID.to_le_bytes());
    only_compressed.extend_from_slice(&8u16.to_le_bytes());
    only_compressed.extend_from_slice(&7_777u64.to_le_bytes());
    let record = raw_directory_record(&header, b"dup.txt".to_vec(), &only_compressed);
    assert_eq!(record.uncompressed_size, 12_345);
    assert_eq!(record.compressed_size, 7_777);
    assert_eq!(record.made_by_system, UNIX_SYSTEM_CODE);
    let listed = raw_record_entry(&record);
    assert!(!listed.is_dir && listed.encrypted);

    // 两个尺寸都是哨兵值：扩展字段先解压尺寸、后压缩尺寸
    let mut both_sentinel = header;
    both_sentinel[UNCOMPRESSED_SIZE_OFFSET..UNCOMPRESSED_SIZE_OFFSET + 4]
        .copy_from_slice(&ZIP64_SIZE_SENTINEL.to_le_bytes());
    let mut both_sizes = Vec::new();
    both_sizes.extend_from_slice(&ZIP64_EXTRA_FIELD_ID.to_le_bytes());
    both_sizes.extend_from_slice(&16u16.to_le_bytes());
    both_sizes.extend_from_slice(&5_000_000_000u64.to_le_bytes());
    both_sizes.extend_from_slice(&4_999_999_000u64.to_le_bytes());
    let record = raw_directory_record(&both_sentinel, b"big.bin".to_vec(), &both_sizes);
    assert_eq!(record.uncompressed_size, 5_000_000_000);
    assert_eq!(record.compressed_size, 4_999_999_000);

    // 扩展字段残缺：不替它猜，按定长字段的值走（说不清的归档由调用方回退）
    let mut truncated_extra = Vec::new();
    truncated_extra.extend_from_slice(&ZIP64_EXTRA_FIELD_ID.to_le_bytes());
    truncated_extra.extend_from_slice(&8u16.to_le_bytes());
    truncated_extra.push(1);
    let record = raw_directory_record(&header, Vec::new(), &truncated_extra);
    assert_eq!(record.compressed_size, u64::from(ZIP64_SIZE_SENTINEL));
}

/// 目录表打不开的原因：按关键词归成中文要点，归不进去的保留原细节
#[test]
fn invalid_archive_details_are_described() {
    let describe = |detail: &str| {
        describe_zip_error(&ZipError::InvalidArchive(std::borrow::Cow::Owned(
            detail.to_string(),
        )))
    };
    assert_eq!(
        describe("Could not find EOCD"),
        "找不到或不完整的中央目录（归档不完整或不是 zip 文件）"
    );
    assert_eq!(
        describe("Truncated ZIP64 end record"),
        "归档不完整（数据被截断）"
    );
    assert_eq!(
        describe("Multi-disk ZIP files are not supported"),
        "多卷 zip（.z01/.z02 跨卷归档）暂不支持"
    );
    assert_eq!(
        describe("Invalid date or time"),
        "归档结构非法: Invalid date or time"
    );
}

/// 条目写到一半失败（密码错）：不留空文件——否则不带 `--force` 重试会把它当成已存在跳过；
/// 这一轮才建出来、还空着的目录（解压根在内）也一并收走。原先就在的输出目录不动
#[test]
fn failed_entry_leaves_no_empty_file() {
    let dir = temp_dir("no-empty");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = format!(
        "{}/tests/fixtures/zip-enc/aes256.zip",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut wrong = options(&archive_path, &output_dir);
    wrong.password = "not-the-password".to_string();
    assert!(extract(&wrong, None).is_err());
    assert!(
        !std::path::Path::new(&output_dir).exists(),
        "解压失败后这一轮建的目录都收走，不留空壳"
    );
    // 输出目录原先就在：失败之后还在，里面不多出任何东西
    std::fs::create_dir_all(&output_dir).unwrap();
    assert!(extract(&wrong, None).is_err());
    assert!(
        std::path::Path::new(&output_dir).is_dir(),
        "原先就在的输出目录不能被删"
    );
    assert_eq!(std::fs::read_dir(&output_dir).unwrap().count(), 0);

    // 改对密码重试：不需要 --force 就能解出来
    let mut right = options(&archive_path, &output_dir);
    right.password = FIXTURE_PASSWORD.to_string();
    let stats = extract(&right, None).unwrap();
    assert_eq!((stats.file_count, stats.skipped), (1, 0));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 并行解压时一批条目一起失败（密码错）：对外报的永远是归档顺序最靠前的那一条，
/// 不随线程调度变（改之前同一条命令连跑几次会点名不同的条目）
#[test]
fn parallel_failures_report_the_first_entry() {
    let dir = temp_dir("first-failure");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut inputs = Vec::new();
    for file_idx in 0..24 {
        let file_path = dir
            .join(format!("f{file_idx:02}.txt"))
            .to_string_lossy()
            .into_owned();
        std::fs::write(&file_path, vec![b'x'; 40_000]).unwrap();
        inputs.push(file_path);
    }
    let archive_path = dir.join("locked.zip").to_string_lossy().into_owned();
    crate::archive::compress(
        &crate::archive::CompressOptions {
            inputs,
            output: archive_path.clone(),
            excludes: Vec::new(),
            level: 1,
            jobs: 2,
            volume_size: 0,
            password: "right".to_string(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        },
        None,
    )
    .unwrap();

    let mut wrong = options(&archive_path, &output_dir);
    wrong.password = "wrong".to_string();
    wrong.force = true;
    wrong.jobs = 8;
    let mut failures = std::collections::HashSet::new();
    for _ in 0..30 {
        failures.insert(extract(&wrong, None).unwrap_err().to_string());
    }
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures
            .iter()
            .next()
            .unwrap()
            .starts_with("解压失败: 写出 f00.txt 失败: "),
        "{failures:?}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 加密样本：没给密码点名加密方案，密码错报密码，给了密码才解；`test` 同理
#[test]
fn encrypted_fixtures() {
    let dir = temp_dir("encrypted");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    for (fixture, scheme) in [
        ("aes256.zip", "WinZip AES-256"),
        ("aes128.zip", "WinZip AES-128"),
        ("zipcrypto.zip", "ZipCrypto"),
    ] {
        let archive_path = format!(
            "{}/tests/fixtures/zip-enc/{fixture}",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut wrong = options(&archive_path, &output_dir);
        wrong.password = "not-the-password".to_string();
        wrong.force = true;
        let wrong_err = extract(&wrong, None).unwrap_err().to_string();
        assert!(
            wrong_err.starts_with("解压失败: 写出 ")
                && wrong_err.ends_with("失败: 密码错误或归档损坏"),
            "{fixture}: {wrong_err}"
        );

        let mut right = options(&archive_path, &output_dir);
        right.password = FIXTURE_PASSWORD.to_string();
        right.force = true;
        let stats = extract(&right, None).unwrap();
        assert!(stats.file_count > 0, "{fixture}: {stats:?}");

        let source = ArchiveSource::open_extract_source(&archive_path).unwrap();
        let untested = test_zip(&source, "").unwrap();
        assert_eq!(untested.tested_entries, 0, "{fixture}");
        assert_eq!(
            untested.failures.len(),
            1,
            "{fixture}: {:?}",
            untested.failures
        );
        assert!(
            untested.failures[0]
                .starts_with(&format!("加密条目未校验（{scheme}，需要 --password）: ")),
            "{fixture}: {}",
            untested.failures[0]
        );
        let tested = test_zip(&source, FIXTURE_PASSWORD).unwrap();
        assert!(
            tested.failures.is_empty(),
            "{fixture}: {:?}",
            tested.failures
        );
        assert!(tested.tested_entries > 0, "{fixture}");
        let no_password =
            extract_zip(&source, &options(&archive_path, &output_dir), None).unwrap_err();
        assert_eq!(
            no_password.to_string(),
            format!("归档已加密（{scheme}）：需要 --password 提供密码")
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 密码表：逐条目挑密码
#[test]
fn password_table_resolves_per_entry() {
    let dir = temp_dir("passtable");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = dir.join("mixed.zip").to_string_lossy().into_owned();
    {
        let mut zip_writer = zip::ZipWriter::new(std::fs::File::create(&archive_path).unwrap());
        for (entry_name, password) in [("one.txt", "first"), ("two.txt", "second")] {
            let entry_options = zip::write::SimpleFileOptions::default()
                .with_aes_encryption(zip::AesMode::Aes256, password);
            zip_writer.start_file(entry_name, entry_options).unwrap();
            zip_writer.write_all(entry_name.as_bytes()).unwrap();
        }
        zip_writer.finish().unwrap();
    }
    let table_path = dir.join("table.txt");
    std::fs::write(&table_path, "one.txt=first\n*=second\n").unwrap();
    let mut table_options = options(&archive_path, &output_dir);
    table_options.password_resolver =
        Some(PasswordTable::parse_file(&table_path.to_string_lossy()).unwrap());
    let stats = extract(&table_options, None).unwrap();
    assert_eq!(stats.file_count, 2);
    assert_eq!(read_text(&format!("{output_dir}/one.txt")), "one.txt");
    assert_eq!(read_text(&format!("{output_dir}/two.txt")), "two.txt");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// CRC 不符：写出时报数据损坏；test 里进失败明细
#[test]
fn corrupted_data_is_detected() {
    let dir = temp_dir("corrupt");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut archive_bytes = build_stored_zip(&[RawEntry::file(b"root/a.txt", b"hello")]);
    // 翻转数据区的一个字节（本地头 30 + 名字 10 之后）
    let data_offset = 30 + "root/a.txt".len();
    archive_bytes[data_offset] ^= 0xff;
    let archive_path = write_archive(&dir, "corrupt.zip", &archive_bytes);
    let extract_err = extract(&options(&archive_path, &output_dir), None)
        .unwrap_err()
        .to_string();
    assert_eq!(
        extract_err,
        "解压失败: 写出 root/a.txt 失败: 数据损坏（CRC 不符）"
    );
    let report = test_zip(
        &ArchiveSource::open_extract_source(&archive_path).unwrap(),
        "",
    )
    .unwrap();
    assert_eq!(
        report.failures,
        vec!["CRC 校验失败: root/a.txt: 数据损坏（CRC 不符）".to_string()]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 用户取消：不写盘，报取消。取消标记是进程级的，用例在子进程里跑——免得干扰并行跑的其它用例
#[test]
fn cancel_reports_cancelled() {
    const CHILD_ENV: &str = "ZPACK_TEST_CANCEL_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "archive::zipread::tests::cancel_reports_cancelled",
            ])
            .env(CHILD_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success(), "子进程里的取消用例失败: {status}");
        return;
    }
    let dir = temp_dir("cancel");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = write_archive(
        &dir,
        "cancel.zip",
        &build_stored_zip(&[RawEntry::file(b"root/a.txt", b"hello")]),
    );
    cancel::request_cancel();
    let cancel_err = extract(&options(&archive_path, &output_dir), None).unwrap_err();
    cancel::reset_cancel();
    assert_eq!(cancel_err, EngineError::Cancelled);
    assert!(!Path::new(&output_dir).join("root/a.txt").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Unix 文件类型掩码判定：仅 `S_IFDIR` 算目录，`S_IFSOCK` / `S_IFBLK` / `S_IFLNK` 不得误判为目录
#[test]
fn unix_directory_detection_masks_file_type_bits() {
    assert!(is_directory_entry(
        true,
        0o040_755u32 << 16,
        &GoStr::from("dir")
    ));
    assert!(!is_directory_entry(
        true,
        0o140_755u32 << 16,
        &GoStr::from("sock")
    ));
    assert!(!is_directory_entry(
        true,
        0o060_660u32 << 16,
        &GoStr::from("blk")
    ));
    assert!(!is_directory_entry(
        true,
        0o120_777u32 << 16,
        &GoStr::from("link")
    ));
}

/// 原始名单重名检查：保留 EFS UTF-8 标志且复原无尾斜杠的 Unix 目录条目不误判重名
#[test]
fn first_raw_duplicate_respects_unix_dirs_and_utf8_flag() {
    let dir = temp_dir("raw-dup-unix-dir");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut unix_dir = RawEntry::unix_file(b"plain_dir", b"", 0o040_755);
    unix_dir.utf8_name = true;
    let mut unix_dir_dup = RawEntry::unix_file(b"plain_dir", b"", 0o040_755);
    unix_dir_dup.utf8_name = true;
    let archive_path = write_archive(
        &dir,
        "unix-dirs.zip",
        &build_stored_zip(&[
            unix_dir,
            unix_dir_dup,
            RawEntry::file(b"plain_dir/a.txt", b"ok"),
        ]),
    );
    let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
    assert_eq!(stats.file_count, 1);
    assert_eq!(read_text(&format!("{output_dir}/plain_dir/a.txt")), "ok");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Windows / macOS 大小写不敏感文件系统：预扫拦截 README.md 与 readme.md 同名竞态，绝不落盘
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn case_insensitive_duplicate_is_rejected_before_writing() {
    let dir = temp_dir("case-dup");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let archive_path = write_archive(
        &dir,
        "case-dup.zip",
        &build_stored_zip(&[
            RawEntry::file(b"README.md", b"UPPER"),
            RawEntry::file(b"readme.md", b"lower"),
        ]),
    );
    let failure = extract(&options(&archive_path, &output_dir), None)
        .unwrap_err()
        .to_string();
    assert!(
        failure.contains("归档含重复条目名"),
        "大小写冲突应被预扫拦截: {failure}"
    );
    assert!(!Path::new(&output_dir).exists(), "冲突归档不得落盘");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// ZIP 解压恢复原始修改时间（通过 0x5455 扩展时间戳），且符号链接支持安全落地与逃逸拦截
#[test]
fn zip_extract_restores_mtime_and_handles_symlinks_safely() {
    let dir = temp_dir("mtime-symlink");
    // 1. mtime 往返恢复（zpack 写出的 0x5455 扩展时间戳应被精确恢复）
    let src_file = dir.join("dated.txt");
    let expected_mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_705_000_000);
    std::fs::write(&src_file, b"timestamped content 1234567890").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&src_file)
        .unwrap()
        .set_modified(expected_mtime)
        .unwrap();
    let zip_path = dir.join("dated.zip").to_string_lossy().into_owned();
    crate::archive::compress(
        &crate::archive::CompressOptions {
            inputs: vec![src_file.to_string_lossy().into_owned()],
            output: zip_path.clone(),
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
    let out_dated = dir.join("out-dated").to_string_lossy().into_owned();
    extract(&options(&zip_path, &out_dated), None).unwrap();
    let restored_mtime = std::fs::metadata(Path::new(&out_dated).join("dated.txt"))
        .unwrap()
        .modified()
        .unwrap();
    let diff = restored_mtime
        .duration_since(expected_mtime)
        .or_else(|_| expected_mtime.duration_since(restored_mtime))
        .unwrap();
    assert!(diff.as_secs() <= 2, "ZIP 解压应恢复 mtime: diff={diff:?}");

    // 2. ZIP 内安全符号链接（支持 Unix 建链或 Windows 无特权降级拷贝）
    let safe_link_zip = write_archive(
        &dir,
        "safe-link.zip",
        &build_stored_zip(&[
            RawEntry::unix_file(b"root/link.txt", b"target.txt", 0o120_777),
            RawEntry::file(b"root/target.txt", b"real body"),
        ]),
    );
    let out_link = dir.join("out-link").to_string_lossy().into_owned();
    let stats = extract(&options(&safe_link_zip, &out_link), None).unwrap();
    assert_eq!(stats.file_count, 2);
    assert_eq!(read_text(&format!("{out_link}/root/link.txt")), "real body");

    // 3. ZIP 内逃逸符号链接被拒绝
    let evil_link_zip = write_archive(
        &dir,
        "evil-link.zip",
        &build_stored_zip(&[RawEntry::unix_file(
            b"root/escape",
            b"../../etc/passwd",
            0o120_777,
        )]),
    );
    let out_evil = dir.join("out-evil").to_string_lossy().into_owned();
    let evil_err = extract(&options(&evil_link_zip, &out_evil), None)
        .unwrap_err()
        .to_string();
    assert!(
        evil_err.contains("不安全符号链接"),
        "逃逸符号链接必须拒绝: {evil_err}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
