//! 单流解压管线的单测：gzip 现压现解，`.Z` / uuencode 用 `core/testdata` 的样本。

use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::*;
use crate::archive::{extract, list_archive, test_archive};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zpack-single-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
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

fn read_text(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|read_err| panic!("读 {path}: {read_err}"))
}

fn write_fixture(dir: &Path, file_name: &str, bytes: &[u8]) -> String {
    std::fs::write(dir.join(file_name), bytes).expect("写夹具");
    dir.join(file_name).to_string_lossy().into_owned()
}

/// gzip 单流：解出为去掉压缩扩展名的单文件；跳过 / 覆盖与容器一致
#[test]
fn gzip_single_stream() {
    let dir = temp_dir("gzip");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let plain = "plain text, not a tar at all\n".repeat(40);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(plain.as_bytes()).unwrap();
    let archive_path = write_fixture(&dir, "notes.txt.gz", &encoder.finish().unwrap());

    let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
    assert_eq!(
        stats,
        ExtractStats {
            output: output_dir.clone(),
            file_count: 1,
            size_bytes: plain.len() as i64,
            skipped: 0,
        }
    );
    assert_eq!(read_text(&format!("{output_dir}/notes.txt")), plain);

    let stats = extract(&options(&archive_path, &output_dir), None).unwrap();
    assert_eq!((stats.file_count, stats.skipped), (0, 1));
    let mut force_options = options(&archive_path, &output_dir);
    force_options.force = true;
    assert_eq!(extract(&force_options, None).unwrap().file_count, 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `.Z` 与 uuencode 样本：按各自规则定输出文件名
#[test]
fn z_and_uue_fixtures() {
    let dir = temp_dir("fixtures");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let fixtures = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));

    let z_path = format!("{fixtures}/z/sample.txt.Z");
    let stats = extract(&options(&z_path, &output_dir), None).unwrap();
    assert_eq!(stats.file_count, 1);
    assert!(read_text(&format!("{output_dir}/sample.txt")).starts_with("1E0A;0044"));

    let uue_path = format!("{fixtures}/uue/basic.uue");
    let stats = extract(&options(&uue_path, &output_dir), None).unwrap();
    assert_eq!(stats.file_count, 1);
    assert_eq!(
        read_text(&format!("{output_dir}/data.bin")),
        "uuencode 夹具载荷：中文与换行\nsecond line 0123456789"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 单文件压缩流的校验：整条流解到尾算通过（1 个条目）；截断、校验和不符都是判定失败，原因照
/// 解码层的。流在能解出一个头块之前就断了：嗅探阶段报损坏，结论照常带回；list / info 说清楚
/// 这种格式没有内容清单；分卷的 gzip 头坏了，解压照实报损坏、不按原始字节拼接还原
#[test]
fn single_stream_test_reads_to_the_end() {
    let dir = temp_dir("test-stream");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let plain: Vec<u8> = b"plain text, not a tar at all\n".repeat(200);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&plain).unwrap();
    let whole = encoder.finish().unwrap();
    const TRUNCATED: &str = "gzip 流被截断（数据不完整）";

    let good = write_fixture(&dir, "notes.txt.gz", &whole);
    let report = test_archive(&good, "").unwrap();
    assert_eq!(
        (
            report.format,
            report.tested_entries,
            report.failures.as_slice()
        ),
        ("gzip", 1, &[][..])
    );
    assert_eq!(
        list_archive(&good, "").unwrap_err().to_string(),
        "gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验"
    );

    // 数据解到一半断了
    let cut = write_fixture(&dir, "cut.txt.gz", &whole[..whole.len() / 2]);
    let report = test_archive(&cut, "").unwrap();
    assert_eq!(report.format, "gzip");
    assert_eq!(report.tested_entries, 0);
    assert_eq!(report.failures, vec![TRUNCATED.to_string()]);
    assert_eq!(
        list_archive(&cut, "").unwrap_err().to_string(),
        format!("无法读取 gzip 归档: {TRUNCATED}")
    );

    // 一个头块都没解出来就断了
    let head = write_fixture(&dir, "head.txt.gz", &whole[..14]);
    let report = test_archive(&head, "").unwrap();
    assert_eq!(report.format, "gzip");
    assert_eq!(report.failures, vec![TRUNCATED.to_string()]);
    assert_eq!(
        extract(&options(&head, &output_dir), None)
            .unwrap_err()
            .to_string(),
        format!("无法读取 gzip 归档: {TRUNCATED}")
    );
    assert!(!dir.join("out").join("head").exists(), "不落盘");

    // 尾部校验和被改
    let mut flipped = whole.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 0xff;
    let bad = write_fixture(&dir, "crc.txt.gz", &flipped);
    assert_eq!(
        test_archive(&bad, "").unwrap().failures,
        vec!["gzip 流校验和不符（数据损坏）".to_string()]
    );

    // 分卷的 gzip：头一卷就断了。不按原始字节拼接还原（还原出来的是同一个坏文件，还会报成功）
    write_fixture(&dir, "notes.txt.gz.001", &whole[..12]);
    write_fixture(&dir, "notes.txt.gz.002", &whole[12..20]);
    let first_volume = dir.join("notes.txt.gz.001").to_string_lossy().into_owned();
    assert_eq!(
        extract(&options(&first_volume, &output_dir), None)
            .unwrap_err()
            .to_string(),
        format!("无法读取 gzip 归档: {TRUNCATED}")
    );
    assert!(!dir.join("out").exists(), "不落盘");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// .001 分卷内层不是归档：按原始字节拼接还原为单文件
#[test]
fn split_raw_file_is_restored() {
    let dir = temp_dir("split");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    write_fixture(&dir, "photo.jpg.001", b"jpeg head");
    write_fixture(&dir, "photo.jpg.002", b" and tail");
    let first_volume = dir.join("photo.jpg.001").to_string_lossy().into_owned();
    let stats = extract(&options(&first_volume, &output_dir), None).unwrap();
    assert_eq!((stats.file_count, stats.size_bytes), (1, 18));
    assert_eq!(
        read_text(&format!("{output_dir}/photo.jpg")),
        "jpeg head and tail"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
