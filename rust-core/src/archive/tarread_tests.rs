//! tar 读取管线的单测：夹具是手工拼的头块（见 `tarfixture`），gzip 壳现压。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::archive::tarfixture::{self, BuildOptions, NO_MAGIC};
use crate::archive::{extract, list_archive, test_archive};

fn gzip_wrap(plain: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(plain).unwrap();
    encoder.finish().unwrap()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zpack-tarread-{name}-{}", std::process::id()));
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
        jobs: 1,
        password: String::new(),
        password_resolver: None,
        temp_dir: String::new(),
    }
}

fn capture_log() -> (LogSink, Arc<Mutex<Vec<String>>>) {
    let log_lines = Arc::new(Mutex::new(Vec::new()));
    let log: LogSink = {
        let log_lines = Arc::clone(&log_lines);
        Arc::new(move |log_line: &crate::contract::LogLine| {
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

/// 普通文件 + 目录 + 符号链接 + 硬链接：内容、链接目标、计数都对
#[test]
fn plain_tar_extracts_with_links() {
    let dir = temp_dir("plain");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut protected = tarfixture::file("root/a.txt", b"alpha");
    protected.mode = 0o600;
    let archive_path = write_archive(
        &dir,
        "plain.tar",
        &tarfixture::build_tar(
            &[
                tarfixture::dir("root/"),
                protected,
                tarfixture::file("root/sub/b.txt", b"beta!"),
                tarfixture::symlink("root/link", "a.txt"),
                tarfixture::symlink("root/sub/up", "../a.txt"),
                tarfixture::hardlink("root/hard", "root/a.txt"),
            ],
            BuildOptions::default(),
        ),
    );
    let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
    assert_eq!(
        stats,
        ExtractStats {
            output: output_dir.clone(),
            file_count: 5,
            size_bytes: 10,
            skipped: 0,
        }
    );
    assert_eq!(read_text(&format!("{output_dir}/root/a.txt")), "alpha");
    assert_eq!(read_text(&format!("{output_dir}/root/sub/b.txt")), "beta!");
    assert_eq!(read_text(&format!("{output_dir}/root/hard")), "alpha");
    // 带 `..` 但落在解压根之内的相对链接照常放行
    assert_eq!(read_text(&format!("{output_dir}/root/sub/up")), "alpha");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::read_link(format!("{output_dir}/root/link")).unwrap(),
            Path::new("a.txt")
        );
        let mode = std::fs::metadata(format!("{output_dir}/root/a.txt"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 路径穿越 / 链接逃逸 / 设备条目 / 重名：先全验后动工，一个字节都不落盘
#[test]
fn unsafe_entries_rejected_before_writing() {
    let dir = temp_dir("unsafe");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut escaping = tarfixture::file("root/ok.txt", b"ok");
    escaping.name = b"../evil".to_vec();
    let cases: Vec<(&str, Vec<tarfixture::RawEntry>, String)> = vec![
        (
            "dotdot.tar",
            vec![escaping],
            "归档含不安全路径: ../evil".to_string(),
        ),
        (
            "absolute_link.tar",
            vec![tarfixture::symlink("root/link", "/etc/passwd")],
            "归档含不安全符号链接: root/link -> /etc/passwd".to_string(),
        ),
        (
            "escaping_link.tar",
            vec![tarfixture::symlink("root/link", "../../outside")],
            "归档含不安全符号链接: root/link -> ../../outside".to_string(),
        ),
        (
            "device.tar",
            vec![tarfixture::special(
                "root/dev",
                tarfixture::TYPE_CHAR_DEVICE,
            )],
            "归档含不安全条目类型（设备/管道/未知类型 \"3\"）: root/dev".to_string(),
        ),
        (
            "fifo.tar",
            vec![tarfixture::special("root/pipe", tarfixture::TYPE_FIFO)],
            "归档含不安全条目类型（设备/管道/未知类型 \"6\"）: root/pipe".to_string(),
        ),
        (
            "bad_hardlink.tar",
            vec![tarfixture::hardlink("root/hard", "../x")],
            "归档含不安全硬链接: root/hard -> ../x".to_string(),
        ),
        (
            "dup.tar",
            vec![
                tarfixture::file("root/a.txt", b"1"),
                tarfixture::file("root/a.txt", b"2"),
            ],
            "归档含重复条目名: root/a.txt".to_string(),
        ),
    ];
    for (file_name, entries, want_error) in cases {
        let archive_path = write_archive(
            &dir,
            file_name,
            &tarfixture::build_tar(&entries, BuildOptions::default()),
        );
        match extract(&options(&archive_path, &output_dir), None) {
            Err(extract_err) => assert_eq!(extract_err.to_string(), want_error, "{file_name}"),
            Ok(stats) => panic!("{file_name} 不该解压成功: {stats:?}"),
        }
        assert!(!Path::new(&output_dir).exists(), "{file_name} 不该落盘");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// tar.gz：解压、列表、完整性校验都走得通；再解一遍全部跳过
#[test]
fn tar_gz_round_trip() {
    let dir = temp_dir("gz");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let plain_tar = tarfixture::build_tar(
        &[
            tarfixture::file("root/a.txt", b"alpha"),
            tarfixture::symlink("root/link", "a.txt"),
        ],
        BuildOptions::default(),
    );
    let archive_path = write_archive(&dir, "book.tar.gz", &gzip_wrap(&plain_tar));

    let (log, _) = capture_log();
    let stats = extract(&options(&archive_path, &output_dir), Some(log)).unwrap();
    assert_eq!((stats.file_count, stats.size_bytes), (2, 5));
    assert_eq!(read_text(&format!("{output_dir}/root/link")), "alpha");

    // 再解一遍：文件与链接都已存在，跳过
    let (log, log_lines) = capture_log();
    let stats = extract(&options(&archive_path, &output_dir), Some(log)).unwrap();
    assert_eq!((stats.file_count, stats.skipped), (0, 2));
    assert_eq!(log_lines.lock().expect("日志锁").len(), 2);

    let info = list_archive(&archive_path, "").unwrap();
    assert_eq!(info.format, "tar.gz");
    assert_eq!(info.entries.len(), 2);
    assert_eq!(info.entries[0].name.lossy_text(), "root/a.txt");
    assert!(!info.entries[1].is_dir && info.entries[1].size == 0);

    let report = test_archive(&archive_path, "").unwrap();
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.tested_entries, 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// gzip 壳的尾部校验和坏了：`test` 读到压缩流尾部时报出来
#[test]
fn test_tar_detects_broken_shell() {
    let dir = temp_dir("broken");
    let mut archive_bytes = gzip_wrap(&tarfixture::build_tar(
        &[tarfixture::file("root/a.txt", b"alpha")],
        BuildOptions::default(),
    ));
    let last = archive_bytes.len() - 1;
    archive_bytes[last] ^= 0xff;
    let archive_path = write_archive(&dir, "broken.tar.gz", &archive_bytes);
    let report = test_archive(&archive_path, "").unwrap();
    assert_eq!(
        report.failures,
        vec!["数据校验失败: 压缩流: gzip 流校验和不符（数据损坏）".to_string()]
    );
    assert_eq!(report.tested_entries, 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 主流工具都读、`tar` crate 原本拒收的三种老式归档：空白数值字段 / 带符号校验和 /
/// 没有 ustar 魔数的 v7——照常解压、列表、校验
#[test]
fn lenient_headers_extract() {
    let dir = temp_dir("lenient");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut blank_dir = tarfixture::dir("root/");
    blank_dir.blank_fields = vec![(124, 12, 0)];
    let mut blank_link = tarfixture::symlink("root/link", "a.txt");
    blank_link.blank_fields = vec![(124, 12, b' ')];
    let mut blank_mode = tarfixture::file("root/a.txt", b"survives old writers");
    blank_mode.blank_fields = vec![(100, 8, 0)];

    let variants: [(&str, Vec<u8>); 3] = [
        (
            "blank.tar",
            tarfixture::build_tar(
                &[blank_dir, blank_link, blank_mode],
                BuildOptions::default(),
            ),
        ),
        (
            "signed.tar",
            tarfixture::build_tar(
                &[tarfixture::file("root/b.txt", b"signed checksum")],
                BuildOptions {
                    signed_checksum: true,
                    ..BuildOptions::default()
                },
            ),
        ),
        (
            "v7.tar",
            tarfixture::build_tar(
                &[tarfixture::file("root/c.txt", b"seventh edition")],
                BuildOptions {
                    magic: NO_MAGIC,
                    end_blocks: 0,
                    ..BuildOptions::default()
                },
            ),
        ),
    ];
    for (file_name, archive_bytes) in &variants {
        let archive_path = write_archive(&dir, file_name, archive_bytes);
        let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
        assert!(stats.file_count > 0, "{file_name}: {stats:?}");
        let info = list_archive(&archive_path, "").unwrap();
        assert_eq!(info.format, "tar", "{file_name}");
        let report = test_archive(&archive_path, "").unwrap();
        assert!(
            report.failures.is_empty(),
            "{file_name}: {:?}",
            report.failures
        );
    }
    assert_eq!(
        read_text(&format!("{output_dir}/root/a.txt")),
        "survives old writers"
    );
    assert_eq!(
        read_text(&format!("{output_dir}/root/link")),
        "survives old writers"
    );
    assert_eq!(
        read_text(&format!("{output_dir}/root/b.txt")),
        "signed checksum"
    );
    assert_eq!(
        read_text(&format!("{output_dir}/root/c.txt")),
        "seventh edition"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 名字另有元数据条目的情况：PAX `path` / `linkpath` 记录（非 ASCII 名、超长名——头块里只是占位）、
/// GNU 长名 / 长链接目标。必须取 `Entry` 上折叠好的名字，不能读头块
#[test]
fn pax_and_gnu_long_names() {
    let dir = temp_dir("pax");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let long_pax_name = format!("root/{}.txt", "长".repeat(60));
    let long_gnu_name = format!("root/{}.txt", "GNU".repeat(40));
    let mut pax_file = tarfixture::file("placeholder", b"pax");
    pax_file.pax_path = Some(long_pax_name.as_bytes().to_vec());
    let mut pax_link = tarfixture::symlink("placeholder", "");
    pax_link.pax_path = Some("root/中 文 链接".to_string().into_bytes());
    pax_link.pax_link_path = Some("中 文 名.txt".to_string().into_bytes());
    let mut gnu_file = tarfixture::file("root/truncated", b"gnu");
    gnu_file.gnu_long_name = Some(long_gnu_name.as_bytes().to_vec());
    let mut gnu_link = tarfixture::symlink("root/gnu-link", "");
    gnu_link.gnu_long_link = Some("中 文 名.txt".to_string().into_bytes());
    let archive_path = write_archive(
        &dir,
        "pax.tar",
        &tarfixture::build_tar(
            &[
                tarfixture::file("root/中 文 名.txt", b"target"),
                pax_file,
                pax_link,
                gnu_file,
                gnu_link,
            ],
            BuildOptions::default(),
        ),
    );
    let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
    assert_eq!(stats.file_count, 5);
    assert_eq!(read_text(&format!("{output_dir}/{long_pax_name}")), "pax");
    assert_eq!(read_text(&format!("{output_dir}/{long_gnu_name}")), "gnu");
    assert_eq!(
        read_text(&format!("{output_dir}/root/中 文 链接")),
        "target"
    );
    assert_eq!(read_text(&format!("{output_dir}/root/gnu-link")), "target");

    let info = list_archive(&archive_path, "").unwrap();
    let names: Vec<String> = info
        .entries
        .iter()
        .map(|entry| entry.name.lossy_text())
        .collect();
    assert_eq!(
        names,
        vec![
            "root/中 文 名.txt".to_string(),
            long_pax_name.clone(),
            "root/中 文 链接".to_string(),
            long_gnu_name,
            "root/gnu-link".to_string(),
        ]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 流被截断：解压在预扫就拒（不落盘）；`test` 照常带回结论——读完的计数、断在哪条
#[test]
fn truncated_tar_is_rejected() {
    let dir = temp_dir("truncated");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let whole = tarfixture::build_tar(
        &[
            tarfixture::file("root/a.txt", b"first entry"),
            tarfixture::file("root/b.txt", &[7u8; tarfixture::BLOCK_BYTES * 3]),
        ],
        BuildOptions::default(),
    );
    // 第二个条目的数据只留下一块多一点
    let cut_at = tarfixture::BLOCK_BYTES * 3 + 5;
    let archive_path = write_archive(&dir, "cut.tar", &whole[..cut_at]);

    let extract_err = extract(&options(&archive_path, &output_dir), None).unwrap_err();
    assert_eq!(
        extract_err.to_string(),
        "无法读取 tar 归档: tar 流被截断（条目数据不完整）"
    );
    assert!(!Path::new(&output_dir).exists());

    let report = test_archive(&archive_path, "").unwrap();
    assert_eq!(report.format, "tar");
    assert_eq!(report.tested_entries, 1);
    assert_eq!(
        report.failures,
        vec![
            "数据校验失败: root/b.txt: tar 流被截断（条目数据不完整）".to_string(),
            "条目读取失败: tar 流被截断（条目数据不完整）".to_string(),
        ]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 压缩壳半截断了 / 尾部校验和坏了：文案点名是哪一层的问题（gzip 流，不是 tar 条目）
#[test]
fn broken_compression_shell_is_named() {
    let dir = temp_dir("shell");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    // 一大块压不动的数据：从中间砍断一定落在条目数据里
    let mut random_state: u64 = 0x9e37_79b9_7f4a_7c15;
    let incompressible: Vec<u8> = (0..40_000u32)
        .map(|_| {
            random_state ^= random_state << 13;
            random_state ^= random_state >> 7;
            random_state ^= random_state << 17;
            random_state.to_le_bytes()[3]
        })
        .collect();
    let plain_tar = tarfixture::build_tar(
        &[tarfixture::file("root/big.bin", &incompressible)],
        BuildOptions::default(),
    );

    let gzip_member = gzip_wrap(&plain_tar);
    let cut_at = gzip_member.len() / 2;
    let cut_path = write_archive(&dir, "cut.tar.gz", &gzip_member[..cut_at]);
    let extract_err = extract(&options(&cut_path, &output_dir), None).unwrap_err();
    assert!(
        extract_err
            .to_string()
            .ends_with("gzip 流被截断（数据不完整）"),
        "{extract_err}"
    );
    assert!(!Path::new(&output_dir).exists(), "半截的归档不该落盘");

    // 尾部校验和坏了：`list` 只读条目头，碰不到流尾；`test` 把压缩壳读到尾才验出来
    let mut flipped = gzip_member;
    let last = flipped.len() - 1;
    flipped[last] ^= 0xff;
    let flipped_path = write_archive(&dir, "flipped.tar.gz", &flipped);
    let report = test_archive(&flipped_path, "").unwrap();
    assert_eq!(
        report.failures,
        vec!["数据校验失败: 压缩流: gzip 流校验和不符（数据损坏）".to_string()]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 校验和不对的头：`list` 如实报错（Go 侧列出一个空归档、exit 0）
#[test]
fn corrupt_checksum_is_reported() {
    let dir = temp_dir("checksum");
    let mut archive_bytes = tarfixture::build_tar(
        &[tarfixture::file("root/a.txt", b"payload")],
        BuildOptions::default(),
    );
    archive_bytes[0] = b'R'; // 改了名字却不重算校验和
    let archive_path = write_archive(&dir, "bad.tar", &archive_bytes);
    let list_err = list_archive(&archive_path, "").unwrap_err().to_string();
    assert_eq!(list_err, "无法读取 tar 归档: tar 头校验和不符（归档损坏）");

    // 第二个头坏了：解压在预扫就拒，点同一句
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let two_entries = tarfixture::build_tar(
        &[
            tarfixture::file("root/a.txt", b"first"),
            tarfixture::file("root/b.txt", b"second"),
        ],
        BuildOptions::default(),
    );
    let second_header = tarfixture::BLOCK_BYTES * 2;
    let mut later_corrupt = two_entries.clone();
    later_corrupt[second_header + 10] ^= 0x01;
    let later_path = write_archive(&dir, "later.tar", &later_corrupt);
    let extract_err = extract(&options(&later_path, &output_dir), None).unwrap_err();
    assert_eq!(
        extract_err.to_string(),
        "无法读取 tar 归档: tar 头校验和不符（归档损坏）"
    );
    assert!(!Path::new(&output_dir).exists());
}

/// PAX 全局元数据头（类型 `g`）不是文件：`list` 不列、`test` 不计、解压不受影响
#[test]
fn pax_global_header_is_not_a_file() {
    let dir = temp_dir("pax-global");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let mut global_header = tarfixture::file("pax_global_header", b"21 comment=global hdr\n");
    global_header.typeflag = b'g';
    let archive_path = write_archive(
        &dir,
        "global.tar",
        &tarfixture::build_tar(
            &[global_header, tarfixture::file("root/a.txt", b"payload")],
            BuildOptions::default(),
        ),
    );

    let info = list_archive(&archive_path, "").unwrap();
    let names: Vec<String> = info
        .entries
        .iter()
        .map(|entry| entry.name.lossy_text())
        .collect();
    assert_eq!(names, vec!["root/a.txt".to_string()]);

    let report = test_archive(&archive_path, "").unwrap();
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.tested_entries, 1);

    let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
    assert_eq!(stats.file_count, 1);
    assert_eq!(read_text(&format!("{output_dir}/root/a.txt")), "payload");
    std::fs::remove_dir_all(&dir).unwrap();
}
