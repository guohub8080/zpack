//! 随机访问容器（7z / rar / cab / wim）读取管线的单测：7z / rar 用 `core/testdata` 里的现成样本，
//! cab 另有手拼的柜（[`super::cabfixture`]）、wim 用镜像构建器造的样本（[`super::wimfixture`]）
//! 做回环验证。

use std::path::PathBuf;

use sha2::{Digest, Sha256};

use super::arfixture::{
    AR_MAGIC, BsdMember, GnuMember, bsd_archive, bsd_member, gnu_archive, gnu_member, member,
};
use super::asarfixture::{AsarFile, AsarSpec, build_asar, build_asar_compact, file as asar_file};
use super::cabfixture::{
    ATTRIB_DIRECTORY, Block, CabCodec, CabinetSpec, FOLDER_CONTINUED_FROM_PREV, FileEntry, Folder,
    METHOD_NONE, build_cabinet, deflate_stream, file_entry, names_cabinet,
    split_block_across_cabinets,
};
use super::common::ScannedEntry;
use super::isofixture::{IsoDirSpec, IsoImageSpec, build_image, dir, file, link};
use super::wimfixture::{
    ATTRIBUTE_NORMAL, ATTRIBUTE_READONLY, REPARSE_TAG_MOUNT_POINT, REPARSE_TAG_SYMLINK, WimImage,
    ads_dentry, build_wim, dir_dentry, file_dentry, hard_link_dentry, junction_reparse_data,
    reparse_dentry, root_dentry, symlink_reparse_data,
};
use super::zipread::WRONG_PASSWORD_TEXT;
use super::{ExtractOptions, ExtractStats, PasswordTable, extract, list_archive, test_archive};
use crate::contract::gostr::GoStr;
use wim_format::Compression;
use wim_format::pipable_write::write_pipable_archive;
use wim_format::repack::WriteOptions;
use wim_format::solid_write::write_solid_archive;
use wim_format::split_join::split_archive;

/// 7z-enc/encrypted.7z 的密码（`verify/verify.sh` 同款）
const SEVENZ_FIXTURE_PASSWORD: &str = "SECRET7";

/// rar-enc/rar4.rar、rar5.rar 里 b.txt 的密码
const RAR_FIRST_PASSWORD: &str = "password";

/// 同一批夹具里 d.txt 的密码
const RAR_SECOND_PASSWORD: &str = "password2";

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// 夹具的绝对路径文本
fn fixture(relative_path: &str) -> String {
    let archive_path = fixture_dir().join(relative_path);
    archive_path
        .canonicalize()
        .unwrap_or(archive_path)
        .to_string_lossy()
        .into_owned()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zpack-containers-{name}-{}", std::process::id()));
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

/// 文件的 sha256（十六进制）
fn sha256_of(path: &std::path::Path) -> String {
    Sha256::digest(std::fs::read(path).expect("读文件"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 解压并断言成功，返回统计
fn extract_ok(engine_options: &ExtractOptions) -> ExtractStats {
    extract(engine_options, None).unwrap_or_else(|extract_err| panic!("解压失败: {extract_err}"))
}

/// 解压并断言失败，返回对外文案
fn extract_err(engine_options: &ExtractOptions) -> String {
    extract(engine_options, None)
        .expect_err("应当解压失败")
        .to_string()
}

/// 列出条目：(名字, 是否目录, 解压后尺寸, 加密)
fn listed_entries(archive_path: &str, password: &str) -> Vec<(String, bool, i64, bool)> {
    let info = list_archive(archive_path, password).expect("列出内容");
    info.entries
        .iter()
        .map(|entry| {
            (
                entry.name.lossy_text(),
                entry.is_dir,
                entry.size,
                entry.encrypted,
            )
        })
        .collect()
}

/// 写一张密码表，返回解析结果
fn password_table(lines: &str) -> PasswordTable {
    let table_path = temp_dir("table").join("table.txt");
    std::fs::write(&table_path, lines).expect("写密码表");
    PasswordTable::parse_file(&table_path.to_string_lossy()).expect("解析密码表")
}

// ══ 7z ══

/// 7z 基本夹具：中文路径、空格、目录条目；并行度拉满结果不变
#[test]
fn sevenz_basic_and_parallel_extract() {
    let dir = temp_dir("7z-basic");
    for jobs in [1usize, 4, 8] {
        let output_dir = dir
            .join(format!("out-{jobs}"))
            .to_string_lossy()
            .into_owned();
        let mut engine_options = options(&fixture("7z/basic.7z"), &output_dir);
        engine_options.jobs = jobs;
        let stats = extract_ok(&engine_options);
        assert_eq!(
            (stats.file_count, stats.size_bytes, stats.skipped),
            (2, 56, 0)
        );
        assert!(
            stats.output.ends_with(&format!("out-{jobs}")),
            "{}",
            stats.output
        );
        let root = std::path::Path::new(&stats.output).join("fixture-root");
        assert_eq!(
            std::fs::read_to_string(root.join("b.txt")).unwrap(),
            "second file"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("资料 目录/载荷 文件.txt")).unwrap(),
            "7z 夹具载荷：中文内容与空格路径"
        );
    }

    // 多条目夹具（50 个文件、两个目录）：块间并行，逐字节与单线程一致
    let single = dir.join("single");
    let parallel = dir.join("parallel");
    let mut single_options = options(&fixture("7z/many.7z"), &single.to_string_lossy());
    single_options.jobs = 1;
    let mut parallel_options = options(&fixture("7z/many.7z"), &parallel.to_string_lossy());
    parallel_options.jobs = 8;
    let single_stats = extract_ok(&single_options);
    let parallel_stats = extract_ok(&parallel_options);
    assert_eq!(single_stats.file_count, 50);
    assert_eq!(
        (parallel_stats.file_count, parallel_stats.size_bytes),
        (single_stats.file_count, single_stats.size_bytes)
    );
    assert_eq!(parallel_stats.size_bytes, 9432);
    let sample = "fixture-many/file-40.txt";
    assert_eq!(
        sha256_of(&single.join(sample)),
        sha256_of(&parallel.join(sample))
    );
    assert_eq!(
        sha256_of(&single.join(sample)),
        "a0f4bd8491f42b68b50acaa7e2b199309f2a9776508ff71ed020dabd26368cef"
    );
    assert_eq!(
        sha256_of(&single.join("fixture-many/子目录/n-1.txt")),
        "cdce81ed471f13626fdea8cf4ee607d5b27d15357c8375c64eafbd313cef70da"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 7z 列表 / 校验：目录名带尾斜杠；逐条解码验 CRC
#[test]
fn sevenz_listing_and_test() {
    let archive_path = fixture("7z/basic.7z");
    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("fixture-root/".to_string(), true, 0, false),
            ("fixture-root/资料 目录/".to_string(), true, 0, false),
            ("fixture-root/b.txt".to_string(), false, 11, false),
            (
                "fixture-root/资料 目录/载荷 文件.txt".to_string(),
                false,
                45,
                false
            ),
        ]
    );
    let report = test_archive(&archive_path, "").expect("校验");
    assert_eq!(report.format, "7z");
    assert_eq!((report.tested_entries, report.failures.len()), (2, 0));
    let info = list_archive(&archive_path, "").unwrap();
    assert_eq!((info.file_count, info.dir_count), (2, 2));
    assert!(!info.encrypted);
}

/// 7z 条目加密（头不加密）：缺密码在动工前报错并点名条目，密码错逐条计入失败，密码对全解出
#[test]
fn sevenz_encrypted_entries() {
    let dir = temp_dir("7z-entries");
    let archive_path = fixture("7z-enc/entries.7z");
    let output_dir = dir.join("out").to_string_lossy().into_owned();

    let mut no_password = options(&archive_path, &output_dir);
    no_password.password = String::new();
    assert_eq!(
        extract_err(&no_password),
        "归档已加密（7z AES-256）：需要 --password 提供密码"
    );
    assert!(!dir.join("out").exists(), "缺密码在动工之前就报错");
    // 没密码的条目没法验：计入失败明细，条目逐个点名（Go 不解密也报通过）
    let report = test_archive(&archive_path, "").unwrap();
    assert_eq!(report.tested_entries, 0);
    assert_eq!(
        report.failures,
        vec![
            "加密条目未校验（7z AES-256，需要 --password）: encdir/plain.txt, encdir/秘密 文件.txt"
                .to_string()
        ]
    );

    let mut wrong_password = options(&archive_path, &output_dir);
    wrong_password.password = "nope".to_string();
    assert_eq!(
        extract_err(&wrong_password),
        format!("解压失败: 写出 encdir/plain.txt 失败: {WRONG_PASSWORD_TEXT}")
    );
    assert!(
        !dir.join("out/encdir/plain.txt").exists(),
        "解不出的不留半成品"
    );
    // encdir 这个目录条目不加密、先建了出来：解压失败后连同解压根一并收走，不留空壳
    assert!(!dir.join("out").exists(), "解压失败后这一轮建的目录都收走");
    let report = test_archive(&archive_path, "nope").unwrap();
    assert_eq!(report.tested_entries, 0);
    assert_eq!(
        report.failures,
        vec![
            format!("CRC 校验失败: encdir/plain.txt: {WRONG_PASSWORD_TEXT}"),
            format!("CRC 校验失败: encdir/秘密 文件.txt: {WRONG_PASSWORD_TEXT}")
        ]
    );

    let mut right_password = options(&archive_path, &output_dir);
    right_password.password = SEVENZ_FIXTURE_PASSWORD.to_string();
    let stats = extract_ok(&right_password);
    assert_eq!((stats.file_count, stats.size_bytes), (2, 41));
    assert_eq!(
        std::fs::read_to_string(dir.join("out/encdir/plain.txt")).unwrap(),
        "plain text payload\n"
    );
    let report = test_archive(&archive_path, SEVENZ_FIXTURE_PASSWORD).unwrap();
    assert_eq!((report.tested_entries, report.failures.len()), (2, 0));
    // 列表标出加密条目（目录条目本身不加密）
    assert_eq!(
        listed_entries(&archive_path, "")
            .into_iter()
            .map(|(name, _, _, encrypted)| (name, encrypted))
            .collect::<Vec<_>>(),
        vec![
            ("encdir/".to_string(), false),
            ("encdir/plain.txt".to_string(), true),
            ("encdir/秘密 文件.txt".to_string(), true),
        ]
    );
    assert!(list_archive(&archive_path, "").unwrap().encrypted);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 7z 加密头：没密码 / 密码错都开不了档，文案分得清
#[test]
fn sevenz_encrypted_header() {
    let dir = temp_dir("7z-header-enc");
    let archive_path = fixture("7z-enc/encrypted.7z");
    let output_dir = dir.join("out").to_string_lossy().into_owned();

    let no_password_text = "无法读取 7z 归档: 归档已加密（7z）：需要 --password 提供密码";
    assert_eq!(
        extract_err(&options(&archive_path, &output_dir)),
        no_password_text
    );
    assert!(!dir.join("out").exists(), "缺密码在动工之前就报错");
    let report = test_archive(&archive_path, "").unwrap();
    assert_eq!((report.tested_entries, report.failures.len()), (0, 1));
    assert_eq!(report.failures, vec![no_password_text.to_string()]);

    let mut wrong_password = options(&archive_path, &output_dir);
    wrong_password.password = "nope".to_string();
    assert_eq!(
        extract_err(&wrong_password),
        format!("无法读取 7z 归档: {WRONG_PASSWORD_TEXT}")
    );
    let report = test_archive(&archive_path, "nope").unwrap();
    assert_eq!(
        report.failures,
        vec![format!("无法读取 7z 归档: {WRONG_PASSWORD_TEXT}")]
    );

    let mut right_password = options(&archive_path, &output_dir);
    right_password.password = SEVENZ_FIXTURE_PASSWORD.to_string();
    let stats = extract_ok(&right_password);
    assert_eq!((stats.file_count, stats.size_bytes), (2, 63));
    assert_eq!(
        sha256_of(&dir.join("out/encdir/plain.txt")),
        "86bb32fcf5b669960559fe2878d8e7267a445935e7c88fe760c4885fe467fab3"
    );
    assert_eq!(
        sha256_of(&dir.join("out/encdir/秘密 文件.txt")),
        "9410f5b0215a1235e0a6aa698ce51210edfd26bdd051ee4fa38460782a6492dd"
    );
    let report = test_archive(&archive_path, SEVENZ_FIXTURE_PASSWORD).unwrap();
    assert_eq!((report.tested_entries, report.failures.len()), (2, 0));
    assert_eq!(
        listed_entries(&archive_path, SEVENZ_FIXTURE_PASSWORD)
            .into_iter()
            .map(|(name, _, _, encrypted)| (name, encrypted))
            .collect::<Vec<_>>(),
        vec![
            ("encdir/".to_string(), false),
            ("encdir/plain.txt".to_string(), true),
            ("encdir/秘密 文件.txt".to_string(), true),
        ]
    );
    assert!(
        list_archive(&archive_path, SEVENZ_FIXTURE_PASSWORD)
            .unwrap()
            .encrypted
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 7z 里的 Unix 符号链接：按链接落地；目标逃出解压根目录的拒绝
#[test]
fn sevenz_symlinks() {
    let dir = temp_dir("7z-links");
    let archive_path = fixture("7z/links.7z");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let stats = extract_ok(&options(&archive_path, &output_dir));
    assert_eq!((stats.file_count, stats.size_bytes), (3, 36));
    let link_root = dir.join("out/linkdir");
    assert_eq!(
        std::fs::read_link(link_root.join("rel.txt"))
            .unwrap()
            .to_string_lossy(),
        "a.txt"
    );
    // 指向上一级、但仍在解压根目录内：放行
    assert_eq!(
        std::fs::read_link(link_root.join("esc.txt"))
            .unwrap()
            .to_string_lossy(),
        "../outside.txt"
    );
    assert_eq!(
        std::fs::read_to_string(link_root.join("rel.txt")).unwrap(),
        "link target file\n"
    );

    // 绝对路径的链接目标：拒绝（与 tar 同一条安全线）
    let unsafe_archive = fixture("7z/abslink.7z");
    let unsafe_output = dir.join("unsafe").to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(&unsafe_archive, &unsafe_output)),
        "解压失败: 写出 l/abs.txt 失败: 归档含不安全符号链接: l/abs.txt -> /etc/hosts"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 7z 数据损坏：校验点名出错的条目与之后没解到的条目；解压删掉写坏的文件
#[test]
fn sevenz_corrupted_payload() {
    let dir = temp_dir("7z-corrupt");
    let mut archive_bytes = std::fs::read(fixture("7z/basic.7z")).unwrap();
    // 压缩数据区中部翻一个字节：第一个文件（b.txt）仍能解出，第二个文件校验失败
    archive_bytes[60] ^= 0x5A;
    let archive_path = dir.join("bad.7z");
    std::fs::write(&archive_path, &archive_bytes).unwrap();
    let archive_path = archive_path.to_string_lossy().into_owned();

    let report = test_archive(&archive_path, "").unwrap();
    assert_eq!(report.tested_entries, 1);
    assert_eq!(
        report.failures,
        vec![
            "CRC 校验失败: fixture-root/资料 目录/载荷 文件.txt: 数据损坏（CRC 校验失败）"
                .to_string()
        ]
    );
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(&archive_path, &output_dir)),
        "解压失败: 写出 fixture-root/资料 目录/载荷 文件.txt 失败: 数据损坏（CRC 校验失败）"
    );
    // 解出的那一个留着，写坏的那个删掉
    assert_eq!(
        std::fs::read_to_string(dir.join("out/fixture-root/b.txt")).unwrap(),
        "second file"
    );
    assert!(
        !dir.join("out/fixture-root/资料 目录/载荷 文件.txt")
            .exists()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 7z 伪头：连签名头都不够长，直接报截断
#[test]
fn sevenz_truncated_header() {
    let dir = temp_dir("7z-fake");
    let fake_path = dir.join("fake.7z");
    std::fs::write(&fake_path, b"7z\xbc\xaf'\x1c rest").unwrap();
    let fake = fake_path.to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(&fake, &dir.join("out").to_string_lossy())),
        "无法读取 7z 归档: 归档头不完整（文件被截断）"
    );
    let report = test_archive(&fake, "").unwrap();
    assert_eq!(
        report.failures,
        vec!["无法读取 7z 归档: 归档头不完整（文件被截断）".to_string()]
    );
    assert_eq!(
        list_archive(&fake, "").unwrap_err().to_string(),
        "无法读取 7z 归档: 归档头不完整（文件被截断）"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// .001 顺序分卷拼出来的 7z：首卷自动拼段，内层按魔数识别
#[test]
fn sevenz_split_volumes() {
    let dir = temp_dir("7z-split");
    let archive_bytes = std::fs::read(fixture("7z/basic.7z")).unwrap();
    let cut = archive_bytes.len() / 2;
    std::fs::write(dir.join("split.7z.001"), &archive_bytes[..cut]).unwrap();
    std::fs::write(dir.join("split.7z.002"), &archive_bytes[cut..]).unwrap();
    let first_volume = dir.join("split.7z.001").to_string_lossy().into_owned();
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let stats = extract_ok(&options(&first_volume, &output_dir));
    assert_eq!((stats.file_count, stats.size_bytes), (2, 56));
    assert_eq!(
        std::fs::read_to_string(dir.join("out/fixture-root/b.txt")).unwrap(),
        "second file"
    );
    let report = test_archive(&first_volume, "").unwrap();
    assert_eq!((report.tested_entries, report.failures.len()), (2, 0));
    let info = list_archive(&first_volume, "").unwrap();
    // 归档尺寸是各段之和
    assert_eq!(info.archive_size, archive_bytes.len() as i64);
    std::fs::remove_dir_all(dir).unwrap();
}

// ══ rar ══

/// rar 单卷：RAR4（带目录与老式符号链接）与 RAR5
#[test]
fn rar_single_volume_extract() {
    let dir = temp_dir("rar-single");
    let rar4 = fixture("rar/single-rar4.rar");
    let output_dir = dir.join("r4").to_string_lossy().into_owned();
    let stats = extract_ok(&options(&rar4, &output_dir));
    // test.txt / testlink / testdir/test.txt（目录不计）
    assert_eq!(
        (stats.file_count, stats.size_bytes, stats.skipped),
        (3, 48, 0)
    );
    assert_eq!(
        sha256_of(&dir.join("r4/test.txt")),
        "5a5f16e01faf8adf92eb4499a2d3e93010c4b41dbb7f698f4a8466d9f58e6dd2"
    );
    // 老式符号链接：条目数据是目标路径，落成链接而不是普通文件
    let link_target = std::fs::read_link(dir.join("r4/testlink")).expect("testlink 应是符号链接");
    assert_eq!(link_target.to_string_lossy(), "test.txt");
    assert_eq!(
        std::fs::read(dir.join("r4/testlink")).unwrap(),
        std::fs::read(dir.join("r4/test.txt")).unwrap()
    );
    assert!(dir.join("r4/testemptydir").is_dir());

    let rar5 = fixture("rar/single-rar5.rar");
    let output_dir = dir.join("r5").to_string_lossy().into_owned();
    let stats = extract_ok(&options(&rar5, &output_dir));
    assert_eq!((stats.file_count, stats.size_bytes), (1, 1200));
    assert_eq!(
        sha256_of(&dir.join("r5/test.bin")),
        "588870a2dade35c2650fbb7898c9a9c7f21fce7c281198604e8d0c9737f2c375"
    );

    // 再解一遍：已存在的跳过；--force 覆盖
    let stats = extract_ok(&options(&rar5, &output_dir));
    assert_eq!((stats.file_count, stats.skipped), (0, 1));
    let mut forced = options(&rar5, &output_dir);
    forced.force = true;
    assert_eq!(extract_ok(&forced).file_count, 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// rar 智能解压定根：散装归档的根目录按归档基名命名，去掉 `.rar` / `.part01.rar`
#[test]
fn rar_smart_root_names() {
    let scattered = [ScannedEntry {
        clean_name: GoStr::from("test.bin"),
        is_dir_entry: false,
    }];
    let root =
        super::common::resolve_target_root("", "/archives/single-rar5.rar", &scattered).unwrap();
    assert!(root.ends_with("single-rar5"), "根目录名不该带后缀: {root}");
    let root =
        super::common::resolve_target_root("", "/archives/test.part01.rar", &scattered).unwrap();
    assert!(root.ends_with("test"), "根目录名不该带分卷后缀: {root}");
    let root = super::common::resolve_target_root("", "/archives/basic.7z", &scattered).unwrap();
    assert!(root.ends_with("basic"), "根目录名不该带 .7z: {root}");
    // 散装 cab / wim / iso 同样去掉后缀（Go 没把这些算进基名）
    for (archive_name, expected_tail) in [
        ("a/stored.cab", "stored"),
        ("a/basic.wim", "basic"),
        ("a/basic.iso", "basic"),
    ] {
        let root = super::common::resolve_target_root("", archive_name, &scattered).unwrap();
        assert!(
            root.ends_with(expected_tail),
            "{archive_name} 的根目录名: {root}"
        );
    }
}

/// rar 列表：目录补尾斜杠、加密条目标出 encrypted、跨卷条目按并好的逻辑条目列
#[test]
fn rar_listing() {
    let archive_path = fixture("rar/single-rar4.rar");
    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("test.txt".to_string(), false, 20, false),
            ("testlink".to_string(), false, 8, false),
            ("testdir/test.txt".to_string(), false, 20, false),
            ("testdir/".to_string(), true, 0, false),
            ("testemptydir/".to_string(), true, 0, false),
        ]
    );
    let info = list_archive(&fixture("rar/test.part01.rar"), "").unwrap();
    assert_eq!(
        (
            info.file_count,
            info.total_uncompressed,
            info.total_compressed
        ),
        (1, 8895, 1065)
    );
    // 中间卷只列自己的条目：part02 只装着上一个文件的下半截
    assert!(listed_entries(&fixture("rar/test.part02.rar"), "").is_empty());

    let mixed = listed_entries(&fixture("rar-enc/rar5.rar"), "");
    assert_eq!(
        mixed
            .iter()
            .map(|(name, _, _, encrypted)| (name.as_str(), *encrypted))
            .collect::<Vec<_>>(),
        vec![
            ("a.txt", false),
            ("b.txt", true),
            ("c.txt", false),
            ("d.txt", true)
        ]
    );
    assert!(
        list_archive(&fixture("rar-enc/rar5.rar"), "")
            .unwrap()
            .encrypted
    );
}

/// rar 多卷：从首卷解出跨卷的文件；指向中间卷 / 缺卷各有明确文案
#[test]
fn rar_multivolume() {
    let dir = temp_dir("rar-multivol");
    let archive_path = fixture("rar/test.part01.rar");
    let output_dir = dir.join("out").to_string_lossy().into_owned();
    let stats = extract_ok(&options(&archive_path, &output_dir));
    assert_eq!((stats.file_count, stats.size_bytes), (1, 8895));
    assert_eq!(
        sha256_of(&dir.join("out/test.txt")),
        "b1040e9bde2125471abc00773c7c589c32ee879354dd188a919988f70b84ea19"
    );
    let report = test_archive(&archive_path, "").unwrap();
    assert_eq!((report.tested_entries, report.failures.len()), (1, 0));

    // 中间卷：开头就是上一个文件的下半截
    let middle = fixture("rar/test.part02.rar");
    let not_first = extract_err(&options(&middle, &output_dir));
    assert!(
        not_first.starts_with("这不是分卷的首卷: 请从首卷 "),
        "{not_first}"
    );
    assert!(not_first.contains("test.part01.rar"));
    let report = test_archive(&middle, "").unwrap();
    assert_eq!(report.tested_entries, 0);
    assert_eq!(report.failures.len(), 1);

    // 缺下一卷
    std::fs::create_dir_all(dir.join("lonely")).unwrap();
    let lonely = dir.join("lonely/test.part01.rar");
    std::fs::copy(&archive_path, &lonely).unwrap();
    let lonely_path = lonely.to_string_lossy().into_owned();
    let missing = extract_err(&options(&lonely_path, &output_dir));
    assert_eq!(
        missing,
        format!(
            "无法读取 rar 归档: 分卷缺失: {}",
            dir.join("lonely/test.part02.rar").display()
        )
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// rar 混合密码：密码表逐文件生效；只给一个密码时解不了的文件点名报错
#[test]
fn rar_mixed_passwords() {
    let dir = temp_dir("rar-mixed");
    for family in ["rar4", "rar5"] {
        let archive_path = fixture(&format!("rar-enc/{family}.rar"));
        let output_dir = dir.join(family).to_string_lossy().into_owned();

        // 缺密码：动工之前就报错
        assert_eq!(
            extract_err(&options(&archive_path, &output_dir)),
            "归档已加密（rar）：需要 --password 提供密码"
        );
        assert!(!dir.join(family).exists());
        let report = test_archive(&archive_path, "").unwrap();
        assert_eq!(report.tested_entries, 2, "不加密的 a / c 照常校验");
        assert_eq!(
            report.failures,
            vec!["加密条目未校验（rar，需要 --password）: b.txt, d.txt".to_string()]
        );

        // 只给 b 的密码：d 解不了，点名报错（a / b / c 已经解出，保留在盘上）
        let one_output_dir = dir
            .join(format!("{family}-one"))
            .to_string_lossy()
            .into_owned();
        let mut one_password = options(&archive_path, &one_output_dir);
        one_password.password = RAR_FIRST_PASSWORD.to_string();
        assert_eq!(
            extract_err(&one_password),
            format!("解压失败: 写出 d.txt 失败: {WRONG_PASSWORD_TEXT}")
        );
        assert!(dir.join(format!("{family}-one")).join("a.txt").is_file());
        assert!(
            !dir.join(format!("{family}-one")).join("d.txt").exists(),
            "解不出的不留半成品"
        );

        // 密码表：b 与 d 各用各的密码，四个文件全解出
        let table_output_dir = dir
            .join(format!("{family}-table"))
            .to_string_lossy()
            .into_owned();
        let mut table_options = options(&archive_path, &table_output_dir);
        table_options.password_resolver = Some(password_table(&format!(
            "b.txt = {RAR_FIRST_PASSWORD}\nd.txt={RAR_SECOND_PASSWORD}\n"
        )));
        let stats = extract_ok(&table_options);
        assert_eq!((stats.file_count, stats.size_bytes), (4, 72));
        for (name, expected_hash) in [
            (
                "a.txt",
                "02dc86d8b326a1cd07526f75b66bb7207c43376b21d9ac2c20bfedf510898861",
            ),
            (
                "b.txt",
                "7ff61dd11ab812fc7f28f4f3b2e2ddf482148942a10ee079ac19295076ff741e",
            ),
            (
                "c.txt",
                "0b8a3f12dc4e493b99fb5e0699c96006b51b05c0461c2e048f25d86a50a58eb8",
            ),
            (
                "d.txt",
                "7e57320eb71e376207695ee851ed2f339cb2000fa3359a19de4c494b472699e1",
            ),
        ] {
            assert_eq!(
                sha256_of(&dir.join(format!("{family}-table")).join(name)),
                expected_hash,
                "{family} {name}"
            );
        }
        let report = test_archive(&archive_path, RAR_FIRST_PASSWORD).unwrap();
        assert_eq!(report.tested_entries, 3);
        assert_eq!(
            report.failures,
            vec![format!("CRC 校验失败: d.txt: {}", WRONG_PASSWORD_TEXT)]
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// rar 伪头
#[test]
fn rar_truncated_header() {
    let dir = temp_dir("rar-fake");
    let fake_path = dir.join("fake.rar");
    std::fs::write(&fake_path, b"Rar!\x1a\x07\x00\x00\x00\x00").unwrap();
    let fake = fake_path.to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(&fake, &dir.join("out").to_string_lossy())),
        "无法读取 rar 归档: rar 归档不完整（数据被截断）"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

// ══ cab ══

/// 现成样本里 dir1/file1 内容的 sha256
const CAB_FILE_ONE_SHA256: &str =
    "d0c504f06bbd64d183524eb35e5482ee5d966d456b905a24147165b2904d301b";

/// 现成样本里 dir2/file2 内容的 sha256
const CAB_FILE_TWO_SHA256: &str =
    "60f47caf717b06cf21b3bbb7775e49269a1b5cd6b94bba62da29a2ecb048ccf2";

/// 空文件的 sha256
const CAB_EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// 可压缩的样例载荷：带行号的重复文本（LZX / Quantum 都找得到匹配）
fn cab_sample_blob(total_len: usize) -> Vec<u8> {
    let mut blob = Vec::with_capacity(total_len + 64);
    let mut line_idx = 0usize;
    while blob.len() < total_len {
        blob.extend_from_slice(
            format!("line {line_idx}: the quick brown fox jumps over the lazy dog\n").as_bytes(),
        );
        line_idx += 1;
    }
    blob.truncate(total_len);
    blob
}

/// 把一柜写进临时目录，返回路径文本
fn write_cabinet(dir: &std::path::Path, name: &str, cabinet: &[u8]) -> String {
    std::fs::create_dir_all(dir).expect("建夹具目录");
    let cabinet_path = dir.join(name);
    std::fs::write(&cabinet_path, cabinet).expect("写夹具");
    cabinet_path.to_string_lossy().into_owned()
}

/// 断言 `root` 下的文件内容与期望逐字节一致
fn assert_file_contents(root: &std::path::Path, expected: &[(&str, &[u8])]) {
    for (name, data) in expected {
        let extracted = std::fs::read(root.join(name))
            .unwrap_or_else(|read_err| panic!("读 {}: {read_err}", root.join(name).display()));
        assert_eq!(extracted, *data, "内容不符: {name}");
    }
}

/// 现成样本的一条用例：夹具、文件数、总字节、每个文件内容的 sha256
struct SampleCase {
    fixture: &'static str,
    file_count: i64,
    size_bytes: i64,
    expected: Vec<(&'static str, &'static str)>,
}

fn sample_case(
    fixture: &'static str,
    file_count: i64,
    size_bytes: i64,
    expected: &[(&'static str, &'static str)],
) -> SampleCase {
    SampleCase {
        fixture,
        file_count,
        size_bytes,
        expected: expected.to_vec(),
    }
}

/// `core/testdata` 里的现成样本（libmspack 语料）：不压缩 / MSZIP / LZX / 三种混装（含 Quantum）
#[test]
fn cab_real_world_samples() {
    let dir = temp_dir("cab-samples");
    let samples = [
        sample_case(
            "cab/stored.cab",
            3,
            138,
            &[
                ("empty", CAB_EMPTY_SHA256),
                ("dir1/file1", CAB_FILE_ONE_SHA256),
                ("dir2/file2", CAB_FILE_TWO_SHA256),
            ],
        ),
        sample_case(
            "cab/mszip.cab",
            4,
            33_138,
            &[
                ("empty", CAB_EMPTY_SHA256),
                (
                    "zero",
                    "8ec8d677b0280efeddd04d0b25d8b80fa50a9825382fa93a17d61c4ca002b1ad",
                ),
                ("dir1/file1", CAB_FILE_ONE_SHA256),
                ("dir2/file2", CAB_FILE_TWO_SHA256),
            ],
        ),
        sample_case(
            "cab/lzx.cab",
            1,
            30,
            &[(
                "e8.bin",
                "f8a84fa33d8787ba02086c341b1fc231be10585c93f0f73ad1fb17e6bea2a128",
            )],
        ),
        sample_case(
            "cab/mixed-quantum.cab",
            3,
            303,
            &[
                (
                    "mszip.txt",
                    "6a2d9536b995c42a9b9daa2c2eaabf9a1e13e594669a420f8d3e66150af33cff",
                ),
                (
                    "lzx.txt",
                    "e978598104671296857e0543f4280f4d4e0506dd3cad5162e9f2a4f604fafc78",
                ),
                (
                    "qtm.txt",
                    "bdcfdaf09e54d61f950b165b201d4ad5f5acfdecff1fc5641e382aa382c74b45",
                ),
            ],
        ),
    ];
    for (sample_idx, sample) in samples.iter().enumerate() {
        let archive_path = fixture(sample.fixture);
        let out_dir = dir
            .join(format!("out-{sample_idx}"))
            .to_string_lossy()
            .into_owned();
        let stats = extract_ok(&options(&archive_path, &out_dir));
        assert_eq!(
            (stats.file_count, stats.size_bytes),
            (sample.file_count, sample.size_bytes),
            "{}",
            sample.fixture
        );
        let root = std::path::Path::new(&stats.output);
        for (name, hash) in &sample.expected {
            assert_eq!(
                sha256_of(&root.join(name)),
                *hash,
                "{}: {name}",
                sample.fixture
            );
        }
        let listed_names: Vec<String> = listed_entries(&archive_path, "")
            .into_iter()
            .map(|(name, ..)| name)
            .collect();
        assert_eq!(
            listed_names,
            sample
                .expected
                .iter()
                .map(|(name, _)| name.to_string())
                .collect::<Vec<_>>(),
            "{}",
            sample.fixture
        );
        let report = test_archive(&archive_path, "").expect("校验");
        assert_eq!(
            (report.tested_entries, report.failures.len()),
            (sample.file_count, 0),
            "{}",
            sample.fixture
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// 手拼柜回环：四种算法（LZX / Quantum 各取两个窗口参数）单柜解出、列出、校验；
/// 目录条目落成目录、空文件照出
#[test]
fn cab_roundtrip_all_methods() {
    let dir = temp_dir("cab-roundtrip");
    let blob = cab_sample_blob(200_000);
    let codecs = [
        CabCodec::None,
        CabCodec::MsZip,
        CabCodec::Lzx(15),
        CabCodec::Lzx(21),
        CabCodec::Quantum(16, 3),
        CabCodec::Quantum(18, 1),
    ];
    for codec in codecs {
        let tag = format!("{:x}", codec.type_compress());
        let cabinet_path = write_cabinet(
            &dir,
            &format!("roundtrip-{tag}.cab"),
            &build_cabinet(&CabinetSpec {
                set_id: 7,
                cabinet_number: 0,
                prev_cabinet: None,
                next_cabinet: None,
                folders: vec![Folder {
                    type_compress: codec.type_compress(),
                    blocks: codec.blocks(&blob),
                }],
                files: vec![
                    file_entry(b"first.bin", 0, 0, 1_000),
                    file_entry(b"mid.bin", 0, 50_000, 70_000),
                    FileEntry {
                        size: 0,
                        folder: 0,
                        offset: 0,
                        attributes: ATTRIB_DIRECTORY,
                        name: b"sub\\dir".to_vec(),
                    },
                    file_entry(b"empty", 0, 0, 0),
                    file_entry(b"last.bin", 0, 190_000, 10_000),
                ],
            }),
        );
        let out_dir = dir
            .join(format!("out-{tag}"))
            .to_string_lossy()
            .into_owned();
        let stats = extract_ok(&options(&cabinet_path, &out_dir));
        assert_eq!(
            (stats.file_count, stats.size_bytes, stats.skipped),
            (4, 81_000, 0),
            "{codec:?}"
        );
        let root = std::path::Path::new(&stats.output);
        assert_file_contents(
            root,
            &[
                ("first.bin", &blob[..1_000]),
                ("mid.bin", &blob[50_000..120_000]),
                ("last.bin", &blob[190_000..]),
                ("empty", b""),
            ],
        );
        assert!(root.join("sub/dir").is_dir(), "{codec:?}");
        assert_eq!(
            listed_entries(&cabinet_path, ""),
            vec![
                ("first.bin".to_string(), false, 1_000, false),
                ("mid.bin".to_string(), false, 70_000, false),
                ("sub/dir/".to_string(), true, 0, false),
                ("empty".to_string(), false, 0, false),
                ("last.bin".to_string(), false, 10_000, false),
            ],
            "{codec:?}"
        );
        let report = test_archive(&cabinet_path, "").expect("校验");
        assert_eq!(
            (report.tested_entries, report.failures.len()),
            (4, 0),
            "{codec:?}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// 两柜一套的载荷范围：early / mid 在 a 登记（mid 跨柜），tail 落在 b 的续接段里
const SPLIT_EARLY: std::ops::Range<usize> = 10_000..30_000;
const SPLIT_MID: std::ops::Range<usize> = 60_000..100_000;
const SPLIT_TAIL: std::ops::Range<usize> = 150_000..200_000;

/// b 自己的文件夹里那个文件的长度
const SPLIT_B_ONLY_LEN: usize = 1_000;

/// 两柜一套：a 的文件夹 0 续到 b 的首文件夹，在第 `cut_block` 块的第 `cut` 字节处劈开
/// （本柜末块解出尺寸记 0，下一柜首块接上位流）。b 另有自己的文件夹 1
struct SplitSet {
    cabinet_a: Vec<u8>,
    cabinet_b: Vec<u8>,
    blob: Vec<u8>,
}

fn split_set(codec: CabCodec, cut_block: usize, cut: usize) -> SplitSet {
    let blob = cab_sample_blob(SPLIT_TAIL.end);
    let whole = codec.blocks(&blob);
    let mut head_blocks = whole[..cut_block].to_vec();
    let (marker_block, resumed_block) = split_block_across_cabinets(whole[cut_block].clone(), cut);
    head_blocks.push(marker_block);
    let mut tail_blocks = vec![resumed_block];
    tail_blocks.extend_from_slice(&whole[cut_block + 1..]);
    let type_compress = codec.type_compress();
    let cabinet_a = build_cabinet(&CabinetSpec {
        set_id: 0x4321,
        cabinet_number: 0,
        prev_cabinet: None,
        next_cabinet: Some(b"multi-b.cab".to_vec()),
        folders: vec![Folder {
            type_compress,
            blocks: head_blocks,
        }],
        files: vec![
            file_entry(b"early.bin", 0, SPLIT_EARLY.start, SPLIT_EARLY.len()),
            file_entry(b"mid.bin", 0, SPLIT_MID.start, SPLIT_MID.len()),
        ],
    });
    let cabinet_b = build_cabinet(&CabinetSpec {
        set_id: 0x4321,
        cabinet_number: 1,
        prev_cabinet: Some(b"multi-a.cab".to_vec()),
        next_cabinet: None,
        folders: vec![
            Folder {
                type_compress,
                blocks: tail_blocks,
            },
            Folder {
                type_compress,
                blocks: codec.blocks(&blob[..SPLIT_B_ONLY_LEN]),
            },
        ],
        files: vec![
            file_entry(
                b"mid.bin",
                FOLDER_CONTINUED_FROM_PREV,
                SPLIT_MID.start,
                SPLIT_MID.len(),
            ),
            file_entry(b"tail.bin", 0, SPLIT_TAIL.start, SPLIT_TAIL.len()),
            file_entry(b"b-only.bin", 1, 0, SPLIT_B_ONLY_LEN),
        ],
    });
    SplitSet {
        cabinet_a,
        cabinet_b,
        blob,
    }
}

/// 把一套的两柜写进目录，返回 (a 的路径, b 的路径)
fn write_split_set(dir: &std::path::Path, split: &SplitSet) -> (String, String) {
    (
        write_cabinet(dir, "multi-a.cab", &split.cabinet_a),
        write_cabinet(dir, "multi-b.cab", &split.cabinet_b),
    )
}

/// 跨柜多卷：四种算法各一套，从首柜或末柜打开都能解全；b 里按 0xFFFD 重复登记的 mid.bin 只列一次
#[test]
fn cab_multicabinet_continuation() {
    let dir = temp_dir("cab-multicab");
    let codecs = [
        CabCodec::None,
        CabCodec::MsZip,
        CabCodec::Lzx(21),
        CabCodec::Quantum(18, 1),
    ];
    for codec in codecs {
        let set_dir = dir.join(format!("set-{:x}", codec.type_compress()));
        let split = split_set(codec, 2, 200);
        let (cabinet_a, cabinet_b) = write_split_set(&set_dir, &split);
        for (entry_idx, entry_path) in [&cabinet_a, &cabinet_b].iter().enumerate() {
            let out_dir = set_dir
                .join(format!("out-{entry_idx}"))
                .to_string_lossy()
                .into_owned();
            let stats = extract_ok(&options(entry_path, &out_dir));
            let total_bytes =
                (SPLIT_EARLY.len() + SPLIT_MID.len() + SPLIT_TAIL.len() + SPLIT_B_ONLY_LEN) as i64;
            assert_eq!(
                (stats.file_count, stats.size_bytes, stats.skipped),
                (4, total_bytes, 0),
                "{codec:?}"
            );
            let root = std::path::Path::new(&stats.output);
            assert_file_contents(
                root,
                &[
                    ("early.bin", &split.blob[SPLIT_EARLY.clone()]),
                    ("mid.bin", &split.blob[SPLIT_MID.clone()]),
                    ("tail.bin", &split.blob[SPLIT_TAIL.clone()]),
                    ("b-only.bin", &split.blob[..SPLIT_B_ONLY_LEN]),
                ],
            );
            let listed_names: Vec<String> = listed_entries(entry_path, "")
                .into_iter()
                .map(|(name, ..)| name)
                .collect();
            assert_eq!(
                listed_names,
                ["early.bin", "mid.bin", "tail.bin", "b-only.bin"],
                "{codec:?}"
            );
            let report = test_archive(entry_path, "").expect("校验");
            assert_eq!(
                (report.tested_entries, report.failures.len()),
                (4, 0),
                "{codec:?}"
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// 缺卷：只留首柜时跨柜的文件报「分卷缺失」，本柜自己的照解；只留末柜时续接段里的文件同理。
/// 没解出来的文件不留空壳
#[test]
fn cab_multicabinet_missing_neighbor() {
    let dir = temp_dir("cab-missing");
    let split = split_set(CabCodec::MsZip, 2, 200);

    let only_a_dir = dir.join("only-a");
    let cabinet_a = write_cabinet(&only_a_dir, "multi-a.cab", &split.cabinet_a);
    let out_a = only_a_dir.join("out").to_string_lossy().into_owned();
    let error_text = extract_err(&options(&cabinet_a, &out_a));
    assert!(
        error_text.contains("mid.bin")
            && error_text.contains("分卷缺失")
            && error_text.ends_with("multi-b.cab"),
        "{error_text}"
    );
    let root_a = std::path::Path::new(&out_a);
    assert_eq!(
        std::fs::read(root_a.join("early.bin")).unwrap(),
        &split.blob[SPLIT_EARLY]
    );
    assert!(!root_a.join("mid.bin").exists(), "没解出来的文件不该留空壳");
    let report = test_archive(&cabinet_a, "").expect("校验");
    assert_eq!(report.tested_entries, 1);
    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert!(
        report.failures[0].contains("分卷缺失"),
        "{}",
        report.failures[0]
    );

    let only_b_dir = dir.join("only-b");
    let cabinet_b = write_cabinet(&only_b_dir, "multi-b.cab", &split.cabinet_b);
    let out_b = only_b_dir.join("out").to_string_lossy().into_owned();
    let error_text = extract_err(&options(&cabinet_b, &out_b));
    assert!(
        error_text.contains("mid.bin")
            && error_text.contains("分卷缺失")
            && error_text.ends_with("multi-a.cab"),
        "{error_text}"
    );
    for leftover in ["mid.bin", "tail.bin"] {
        assert!(
            !std::path::Path::new(&out_b).join(leftover).exists(),
            "{leftover}"
        );
    }
    let report = test_archive(&cabinet_b, "").expect("校验");
    assert_eq!(report.tested_entries, 1, "b-only.bin 不依赖缺失的柜");
    assert_eq!(report.failures.len(), 2, "{:?}", report.failures);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 文件名与属性：UTF-8 名（0x80）原样落盘、GBK 名（无标记）尽力解码、目录条目（0x10）落成目录、
/// 只读位映射成 0444
#[test]
fn cab_utf8_names_and_directory_entries() {
    let dir = temp_dir("cab-names");
    let blob: Vec<u8> = (0..90u32)
        .map(|byte_idx| (byte_idx * 13 + 5) as u8)
        .collect();
    let cabinet_path = write_cabinet(&dir, "names.cab", &names_cabinet());
    let out_dir = dir.join("out").to_string_lossy().into_owned();
    let stats = extract_ok(&options(&cabinet_path, &out_dir));
    assert_eq!((stats.file_count, stats.size_bytes), (3, 90));
    let root = std::path::Path::new(&out_dir);
    assert_file_contents(
        root,
        &[
            ("中文 文件.txt", &blob[..30]),
            ("GBK名.txt", &blob[30..70]),
            ("readonly.txt", &blob[70..90]),
        ],
    );
    assert!(root.join("emptydir").is_dir());
    let readonly_mode = std::fs::metadata(root.join("readonly.txt"))
        .unwrap()
        .permissions();
    assert!(readonly_mode.readonly(), "{readonly_mode:?}");
    assert_eq!(
        listed_entries(&cabinet_path, ""),
        vec![
            ("中文 文件.txt".to_string(), false, 30, false),
            ("emptydir/".to_string(), true, 0, false),
            ("GBK名.txt".to_string(), false, 40, false),
            ("readonly.txt".to_string(), false, 20, false),
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 损坏与非法的柜：截断 / 文件夹索引越界 / 不支持的算法 / MSZIP 块签名不符或数据不完整 /
/// 条目范围越过文件夹数据，各有明确文案；没解出来的文件不留空壳
#[test]
fn cab_damaged_cabinets() {
    let dir = temp_dir("cab-damaged");
    let data = cab_sample_blob(100);
    let single_cabinet = |folder: Folder, files: Vec<FileEntry>| {
        build_cabinet(&CabinetSpec {
            set_id: 1,
            cabinet_number: 0,
            prev_cabinet: None,
            next_cabinet: None,
            folders: vec![folder],
            files,
        })
    };
    let plain_folder = || Folder {
        type_compress: METHOD_NONE,
        blocks: CabCodec::None.blocks(&data),
    };
    let good = single_cabinet(plain_folder(), vec![file_entry(b"f.txt", 0, 0, data.len())]);
    let out_dir = dir.join("out").to_string_lossy().into_owned();

    // 头被截断：列出 / 校验 / 解压同一句
    let truncated = write_cabinet(&dir, "truncated.cab", &good[..20]);
    let truncated_text = "无法读取 cab 归档: 归档不完整（数据被截断）";
    assert_eq!(extract_err(&options(&truncated, &out_dir)), truncated_text);
    let report = test_archive(&truncated, "").expect("校验给出结论");
    assert_eq!(report.format, "cab");
    assert_eq!(report.tested_entries, 0);
    assert_eq!(report.failures, vec![truncated_text.to_string()]);
    assert_eq!(
        list_archive(&truncated, "")
            .expect_err("列不出")
            .to_string(),
        truncated_text
    );

    // 文件指向不存在的文件夹
    let bad_folder = write_cabinet(
        &dir,
        "bad-folder.cab",
        &single_cabinet(plain_folder(), vec![file_entry(b"f.txt", 5, 0, data.len())]),
    );
    assert_eq!(
        extract_err(&options(&bad_folder, &out_dir)),
        "无法读取 cab 归档: 文件夹索引越界"
    );

    // 不认识的压缩算法：列得出，解的时候才报
    let unknown_method = write_cabinet(
        &dir,
        "unknown-method.cab",
        &single_cabinet(
            Folder {
                type_compress: 7,
                blocks: CabCodec::None.blocks(&data),
            },
            vec![file_entry(b"f.txt", 0, 0, data.len())],
        ),
    );
    let unknown_out = dir.join("out-unknown").to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(&unknown_method, &unknown_out)),
        "解压失败: 写出 f.txt 失败: 暂不支持的 cab 压缩算法: 7"
    );
    assert!(
        !dir.join("out-unknown").join("f.txt").exists(),
        "开流失败不留空文件"
    );
    let report = test_archive(&unknown_method, "").expect("校验给出结论");
    assert_eq!(
        report.failures,
        vec!["数据校验失败: f.txt: 暂不支持的 cab 压缩算法: 7".to_string()]
    );

    // MSZIP：签名不对 / 压缩数据不完整
    let mszip_blocks = CabCodec::MsZip.blocks(&data);
    let bad_signature = single_cabinet(
        Folder {
            type_compress: CabCodec::MsZip.type_compress(),
            blocks: vec![Block {
                packed: b"XX".to_vec(),
                unpacked: 20,
            }],
        },
        vec![file_entry(b"f.txt", 0, 0, 20)],
    );
    let bad_signature = write_cabinet(&dir, "bad-signature.cab", &bad_signature);
    let signature_out = dir.join("out-signature").to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(&bad_signature, &signature_out)),
        "解压失败: 写出 f.txt 失败: 无法读取 cab 归档: MSZIP 块签名不符"
    );
    assert!(!dir.join("out-signature").join("f.txt").exists());

    let mut cut_stream = mszip_blocks[0].clone();
    cut_stream.packed.truncate(6);
    let incomplete = single_cabinet(
        Folder {
            type_compress: CabCodec::MsZip.type_compress(),
            blocks: vec![cut_stream],
        },
        vec![file_entry(b"f.txt", 0, 0, data.len())],
    );
    let incomplete = write_cabinet(&dir, "incomplete.cab", &incomplete);
    assert_eq!(
        extract_err(&options(&incomplete, &out_dir)),
        "解压失败: 写出 f.txt 失败: 无法读取 cab 归档: MSZIP 解压失败（压缩数据不完整）"
    );

    // 条目声明的尺寸大过文件夹的数据
    let oversized = write_cabinet(
        &dir,
        "oversized.cab",
        &single_cabinet(
            plain_folder(),
            vec![file_entry(b"f.txt", 0, 0, data.len() + 500)],
        ),
    );
    assert_eq!(
        extract_err(&options(&oversized, &out_dir)),
        "解压失败: 写出 f.txt 失败: 无法读取 cab 归档: 条目越界"
    );
    assert!(!dir.join("out").join("f.txt").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// 文件夹解出的数据超过内存上限时溢写临时文件（落点由 `--temp-dir` 指定），解完清掉
#[test]
fn cab_large_folder_spills_to_temp_dir() {
    let dir = temp_dir("cab-spill");
    // 2100 块 × 32K ≈ 65.6MB，刚过 64MB 的内存上限；全零数据压得极小
    let block_len = 32_768usize;
    let block_count = 2_100usize;
    let mut packed_block = b"CK".to_vec();
    packed_block.extend_from_slice(&deflate_stream(
        &vec![0u8; block_len],
        &[],
        flate2::Compression::fast(),
    ));
    let cabinet_path = write_cabinet(
        &dir,
        "big.cab",
        &build_cabinet(&CabinetSpec {
            set_id: 9,
            cabinet_number: 0,
            prev_cabinet: None,
            next_cabinet: None,
            folders: vec![Folder {
                type_compress: CabCodec::MsZip.type_compress(),
                blocks: vec![
                    Block {
                        packed: packed_block,
                        unpacked: block_len,
                    };
                    block_count
                ],
            }],
            files: vec![file_entry(b"big.bin", 0, 0, block_len * block_count)],
        }),
    );
    let spill_dir = dir.join("spill");
    let mut engine_options = options(&cabinet_path, &dir.join("out").to_string_lossy());
    engine_options.temp_dir = spill_dir.to_string_lossy().into_owned();
    let stats = extract_ok(&engine_options);
    let total_len = (block_len * block_count) as i64;
    assert_eq!((stats.file_count, stats.size_bytes), (1, total_len));
    let extracted = std::fs::read(std::path::Path::new(&stats.output).join("big.bin")).unwrap();
    assert_eq!(extracted.len(), block_len * block_count);
    assert!(extracted.iter().all(|&byte| byte == 0));
    assert_eq!(
        std::fs::read_dir(&spill_dir).unwrap().count(),
        0,
        "溢写文件解完该清掉"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 生成差分夹具 `core/testdata/cab/` 里的手拼样本（两柜一套 × MSZIP 与 LZX、名字与属性样本）。
/// 平时不跑，改了拼柜逻辑才重跑：
/// `ZPACK_WRITE_CAB_FIXTURES=1 cargo test -p rust-core write_cab_fixtures -- --ignored`
#[test]
#[ignore]
fn write_cab_fixtures() {
    if std::env::var("ZPACK_WRITE_CAB_FIXTURES").is_err() {
        return;
    }
    let out_dir = fixture_dir().join("cab");
    std::fs::create_dir_all(&out_dir).expect("建夹具目录");
    let mszip = split_set(CabCodec::MsZip, 2, 200);
    std::fs::write(out_dir.join("multi-a.cab"), &mszip.cabinet_a).unwrap();
    std::fs::write(out_dir.join("multi-b.cab"), &mszip.cabinet_b).unwrap();
    // LZX 那套的柜里链接写的也是 multi-a / multi-b，所以放进自己的子目录
    let lzx = split_set(CabCodec::Lzx(21), 3, 700);
    let lzx_dir = out_dir.join("lzxmulti");
    std::fs::create_dir_all(&lzx_dir).unwrap();
    std::fs::write(lzx_dir.join("multi-a.cab"), &lzx.cabinet_a).unwrap();
    std::fs::write(lzx_dir.join("multi-b.cab"), &lzx.cabinet_b).unwrap();
    std::fs::write(out_dir.join("names.cab"), names_cabinet()).unwrap();
}

// ══ wim ══

/// 压缩资源的块尺寸
const WIM_CHUNK_BYTES: u32 = 32768;

/// 硬链接组号
const HARD_LINK_GROUP_ID: u64 = 17;

/// 确定性的伪随机字节（线性同余）：造不可压的载荷
fn wim_pseudorandom_bytes(total_len: usize) -> Vec<u8> {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    (0..total_len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

/// 多块的文本载荷：带行号的重复文本，跨过两个压缩块
fn wim_text_payload() -> Vec<u8> {
    let mut payload = Vec::new();
    for line_idx in 0..2400 {
        payload.extend_from_slice(
            format!("wim line {line_idx}: the quick brown fox jumps over the lazy dog\n")
                .as_bytes(),
        );
    }
    payload
}

/// 压缩资源用的块尺寸（不压缩时必须是 0）
fn wim_chunk_bytes(compression: Compression) -> u32 {
    if compression == Compression::None {
        0
    } else {
        WIM_CHUNK_BYTES
    }
}

/// 链接与属性样本：目录、相对 / 绝对符号链接、目录联接、硬链接、命名数据流、只读、
/// 空文件、中文与空格路径
fn links_wim_bytes(compression: Compression) -> Vec<u8> {
    build_wim(compression, wim_chunk_bytes(compression), |builder| {
        let mut add_blob = |payload: &[u8]| builder.add_blob(payload).expect("加数据块");
        let target_hash = add_blob(b"link target payload\n");
        let hard_hash = add_blob(b"hard linked payload\n");
        let ads_hash = add_blob(b"main stream\n");
        let stream_hash = add_blob(b"named stream content\n");
        let down_hash = add_blob(b"downstream\n");
        let cjk_hash = add_blob("wim 夹具载荷：中文与空格路径".as_bytes());
        let rel_hash = add_blob(&symlink_reparse_data("target.txt", true));
        let down_rel_hash = add_blob(&symlink_reparse_data("dir\\target.txt", true));
        let up_hash = add_blob(&symlink_reparse_data("..\\target.txt", true));
        let abs_hash = add_blob(&symlink_reparse_data(
            "\\??\\C:\\Windows\\notepad.exe",
            false,
        ));
        let junction_hash = add_blob(&junction_reparse_data("\\??\\C:\\Users\\me\\Documents"));
        let hard = {
            let mut dentry = file_dentry("hard.txt", ATTRIBUTE_NORMAL, hard_hash);
            dentry.inode_union = HARD_LINK_GROUP_ID;
            dentry
        };
        vec![WimImage {
            name: Some("links".to_string()),
            nodes: vec![
                root_dentry(vec![1, 8, 9, 10, 11, 12, 13, 14, 15]),
                dir_dentry("dir", vec![2, 3, 4, 5]),
                file_dentry("target.txt", ATTRIBUTE_NORMAL, target_hash),
                reparse_dentry("inner-link", false, REPARSE_TAG_SYMLINK, 0, rel_hash),
                file_dentry("empty.txt", ATTRIBUTE_NORMAL, [0; 20]),
                dir_dentry("sub", vec![6, 7]),
                file_dentry("down.txt", ATTRIBUTE_NORMAL, down_hash),
                reparse_dentry("up-link", false, REPARSE_TAG_SYMLINK, 0, up_hash),
                reparse_dentry("rel-link", false, REPARSE_TAG_SYMLINK, 0, down_rel_hash),
                reparse_dentry("junction", true, REPARSE_TAG_MOUNT_POINT, 0, junction_hash),
                reparse_dentry("abs-link", false, REPARSE_TAG_SYMLINK, 0, abs_hash),
                hard.clone(),
                hard_link_dentry("alias.txt", &hard, HARD_LINK_GROUP_ID),
                file_dentry("ro.txt", ATTRIBUTE_READONLY | ATTRIBUTE_NORMAL, hard_hash),
                ads_dentry("ads.txt", ads_hash, "extra", stream_hash),
                dir_dentry("资料 目录", vec![16]),
                file_dentry("载荷 文件.txt", ATTRIBUTE_NORMAL, cjk_hash),
            ],
        }]
    })
    .expect("写 wim")
}

/// 多块载荷的镜像：一个跨两个压缩块的文本文件 + 一个不可压的小文件
fn bulk_wim_images(builder: &mut wim_format::image_build::ImageBuilder) -> Vec<WimImage> {
    let text_hash = builder.add_blob(&wim_text_payload()).expect("加数据块");
    let random_hash = builder
        .add_blob(&wim_pseudorandom_bytes(24_000))
        .expect("加数据块");
    vec![WimImage {
        name: Some("bulk".to_string()),
        nodes: vec![
            root_dentry(vec![1, 3]),
            dir_dentry("data", vec![2]),
            file_dentry("big.txt", ATTRIBUTE_NORMAL, text_hash),
            file_dentry("random.bin", ATTRIBUTE_NORMAL, random_hash),
        ],
    }]
}

/// 不压缩的多块载荷 wim（改写其它压缩形态的底稿）
fn bulk_wim_bytes(compression: Compression) -> Vec<u8> {
    build_wim(compression, wim_chunk_bytes(compression), bulk_wim_images).expect("写 wim")
}

/// 超过一个读取跨度（1MB）的大文件：行号与内容都变，压到几十 KB；读流要跨多个压缩块、
/// 多个跨度
fn wim_huge_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(1_150_000);
    for line_idx in 0..14_000 {
        payload.extend_from_slice(
            format!("huge line {line_idx:06}: {}\n", "zpack wim span payload ")
                .repeat(3)
                .as_bytes(),
        );
    }
    payload
}

/// 大文件 wim（LZX）：一个 1MB 以上的文件
fn spans_wim_bytes() -> Vec<u8> {
    build_wim(Compression::Lzx, WIM_CHUNK_BYTES, |builder| {
        let huge_hash = builder.add_blob(&wim_huge_payload()).expect("加数据块");
        vec![WimImage {
            name: Some("spans".to_string()),
            nodes: vec![
                root_dentry(vec![1]),
                dir_dentry("data", vec![2]),
                file_dentry("huge.txt", ATTRIBUTE_NORMAL, huge_hash),
            ],
        }]
    })
    .expect("写 wim")
}

/// 双镜像 wim：两个镜像共用同一个数据块，镜像名带空格与中文
fn multi_wim_bytes() -> Vec<u8> {
    build_wim(Compression::Lzx, WIM_CHUNK_BYTES, |builder| {
        let app_hash = builder
            .add_blob(b"application payload\n")
            .expect("加数据块");
        let boot_hash = builder.add_blob(b"[boot loader]\n").expect("加数据块");
        let notes_hash = builder
            .add_blob("镜像二的说明".as_bytes())
            .expect("加数据块");
        vec![
            WimImage {
                name: Some("Windows PE".to_string()),
                nodes: vec![
                    root_dentry(vec![1, 3]),
                    dir_dentry("Program Files", vec![2]),
                    file_dentry("app.exe", ATTRIBUTE_NORMAL, app_hash),
                    file_dentry("boot.ini", ATTRIBUTE_NORMAL, boot_hash),
                ],
            },
            WimImage {
                name: Some("恢复镜像 2".to_string()),
                nodes: vec![
                    root_dentry(vec![1, 3]),
                    dir_dentry("Program Files", vec![2]),
                    file_dentry("app.exe", ATTRIBUTE_NORMAL, app_hash),
                    file_dentry("说明.txt", ATTRIBUTE_NORMAL, notes_hash),
                ],
            },
        ]
    })
    .expect("写 wim")
}

/// 写出 `core/testdata/wim` 的全部夹具：
/// `ZPACK_WRITE_WIM_FIXTURES=1 cargo test -p rust-core write_wim_fixtures -- --ignored`
/// （`ZPACK_WRITE_WIM_FIXTURES_DIR` 可改输出目录）
#[test]
#[ignore]
fn write_wim_fixtures() {
    assert_eq!(
        std::env::var("ZPACK_WRITE_WIM_FIXTURES").as_deref(),
        Ok("1"),
        "重写入库夹具需要显式设置 ZPACK_WRITE_WIM_FIXTURES=1"
    );
    let out_dir = std::env::var("ZPACK_WRITE_WIM_FIXTURES_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| fixture_dir().join("wim"));
    std::fs::create_dir_all(&out_dir).expect("建夹具目录");
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(out_dir.join(name), bytes)
            .unwrap_or_else(|write_err| panic!("写 {name}: {write_err}"));
    };
    write("links.wim", &links_wim_bytes(Compression::Lzx));
    write("multi.wim", &multi_wim_bytes());
    write("spans.wim", &spans_wim_bytes());
    write("xpress.wim", &bulk_wim_bytes(Compression::Xpress));
    write("lzms.wim", &bulk_wim_bytes(Compression::Lzms));
    let bulk_plain = bulk_wim_bytes(Compression::None);
    let bulk_archive = wim_format::archive::Archive::open(&bulk_plain).expect("读回底稿");
    let solid = write_solid_archive(
        &bulk_archive,
        WriteOptions {
            compression: Compression::Xpress,
            chunk_size: WIM_CHUNK_BYTES,
            integrity: false,
        },
    )
    .expect("写固实 wim");
    write("solid.wim", &solid);
    let pipable = write_pipable_archive(
        &bulk_archive,
        WriteOptions {
            compression: Compression::Xpress,
            chunk_size: WIM_CHUNK_BYTES,
            integrity: false,
        },
    )
    .expect("写可管道 wim");
    write("pipable.wim", &pipable);
    let links = links_wim_bytes(Compression::Lzx);
    let parts = split_archive(&links, 64, [0x51; 16], false).expect("分割 wim");
    write("split.swm", &parts[0]);
    eprintln!("split parts: {}", parts.len());
}

// ── wim 单测 ──

/// wim 夹具的绝对路径
fn wim_fixture(name: &str) -> String {
    fixture(&format!("wim/{name}"))
}

/// 收集过程日志的出口：返回（出口, 收集到的日志行）
fn log_collector() -> (
    super::common::LogSink,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_lines = lines.clone();
    let sink: super::common::LogSink =
        std::sync::Arc::new(move |line: &crate::contract::LogLine| {
            sink_lines
                .lock()
                .expect("日志锁")
                .push(line.message.clone());
        });
    (sink, lines)
}

/// 某段数据在归档里首次出现的位置（造损坏样本用）
fn byte_position(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("归档里应有这段数据")
}

/// 现成样本 basic.wim（LZX）：三个文件的 sha256、列表与校验
#[test]
fn wim_sample_extraction() {
    let dir = temp_dir("wim-basic");
    let archive_path = wim_fixture("basic.wim");
    let output_dir = dir.join("out");
    let stats = extract_ok(&options(&archive_path, &output_dir.to_string_lossy()));
    assert_eq!(
        (stats.file_count, stats.size_bytes, stats.skipped),
        (3, 32823, 0)
    );
    for (name, expected_sha256) in [
        (
            "b.txt",
            "93edf8a2e5f649acef417550b6fc02fe4e11775e37d56c7232ac08afa1d6b7ed",
        ),
        (
            "big-ish.bin",
            "586f6612a3af46d7e6ed64bea89fc56bbf67fbee7b3071e0e8408fffe49ef2da",
        ),
        (
            "资料 目录/载荷 文件.txt",
            "b2ff3392c2fc4db338dccbc87a7e1c4cf97fdd6c7bed210352f8d546de2882bf",
        ),
    ] {
        assert_eq!(sha256_of(&output_dir.join(name)), expected_sha256, "{name}");
    }

    // 列表：目录补尾斜杠；校验：三个文件逐个读到尾验 SHA-1
    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("b.txt".to_string(), false, 15, false),
            ("big-ish.bin".to_string(), false, 32768, false),
            ("资料 目录/".to_string(), true, 0, false),
            ("资料 目录/载荷 文件.txt".to_string(), false, 40, false),
        ]
    );
    let report = test_archive(&archive_path, "").expect("校验");
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.tested_entries, 3);

    // 散装包：智能解压的根目录按归档基名命名（不带后缀）
    let scattered = [ScannedEntry {
        clean_name: GoStr::from("b.txt"),
        is_dir_entry: false,
    }];
    let root = super::common::resolve_target_root("", "/archives/basic.wim", &scattered).unwrap();
    assert!(root.ends_with("/basic"), "根目录名不该带 .wim: {root}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// 链接与属性样本：归档内的链接是符号链接（反斜杠换成 `/`），归档外的按普通文件落地并记日志；
/// 硬链接两份都在，命名数据流只落主流，只读位进权限位
#[test]
fn wim_links_and_attributes() {
    let dir = temp_dir("wim-links");
    let archive_path = wim_fixture("links.wim");
    let output_dir = dir.join("out");
    let (sink, lines) = log_collector();
    let stats = extract(
        &options(&archive_path, &output_dir.to_string_lossy()),
        Some(sink),
    )
    .expect("解压");
    assert_eq!(
        (stats.file_count, stats.size_bytes, stats.skipped),
        (13, 186, 0)
    );

    for (link_name, expected_target) in [
        ("dir/inner-link", "target.txt"),
        ("rel-link", "dir/target.txt"),
        ("dir/sub/up-link", "../target.txt"),
    ] {
        assert_symlink(&output_dir.join(link_name), expected_target);
    }
    assert_file_contents(
        &output_dir,
        &[
            ("abs-link", b"C:\\Windows\\notepad.exe"),
            ("junction", b"C:\\Users\\me\\Documents"),
            ("ads.txt", b"main stream\n"),
            ("hard.txt", b"hard linked payload\n"),
            ("alias.txt", b"hard linked payload\n"),
            ("ro.txt", b"hard linked payload\n"),
            ("dir/empty.txt", b""),
        ],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(output_dir.join("ro.txt"))
            .expect("读属性")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o444, "只读属性应落成 r--r--r--");
    }

    let logged = lines.lock().expect("日志锁").clone();
    for expected_line in [
        "链接的目标在归档外，按普通文件落地: abs-link -> C:\\Windows\\notepad.exe",
        "链接的目标在归档外，按普通文件落地: junction -> C:\\Users\\me\\Documents",
        "命名数据流（ADS）不落地，已跳过 1 个",
    ] {
        assert!(
            logged.iter().any(|line| line == expected_line),
            "缺少日志 {expected_line}: {logged:?}"
        );
    }

    // 链接不是目录；校验把 10 个文件与 3 个链接都算上
    let directory_names: Vec<String> = listed_entries(&archive_path, "")
        .into_iter()
        .filter(|(_, is_dir, ..)| *is_dir)
        .map(|(name, ..)| name)
        .collect();
    assert_eq!(directory_names, ["dir/", "dir/sub/", "资料 目录/"]);
    let report = test_archive(&archive_path, "").expect("校验");
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.tested_entries, 13);
    std::fs::remove_dir_all(dir).unwrap();
}

/// XPRESS / LZMS / 固实 / 可管道（`WLPWM`）：跨两个压缩块的文本 + 不可压的二进制，
/// 四种形态解出的内容一致；可管道的魔数也认
#[test]
fn wim_compression_variants() {
    let dir = temp_dir("wim-codecs");
    for fixture_name in ["xpress", "lzms", "solid", "pipable"] {
        let archive_path = wim_fixture(&format!("{fixture_name}.wim"));
        let mut source =
            super::source::ArchiveSource::open_extract_source(&archive_path).expect("开归档源");
        assert_eq!(
            super::format::sniff_source(&mut source).expect("识别格式"),
            super::format::Format::Wim,
            "{fixture_name}.wim 应识别为 wim"
        );
        let output_dir = dir.join(fixture_name);
        let stats = extract_ok(&options(&archive_path, &output_dir.to_string_lossy()));
        assert_eq!(
            (stats.file_count, stats.size_bytes),
            (2, 164490),
            "{fixture_name}"
        );
        for (name, expected_sha256) in [
            (
                "data/big.txt",
                "326e8835fbd9651548c9849ac5e0f5fe3c6b78698e8a0532527ee241446318a6",
            ),
            (
                "random.bin",
                "55b42f34bc259da46a1cb23e90aa84a840304fd8bf5078c14a8836ebbba33fc3",
            ),
        ] {
            assert_eq!(
                sha256_of(&output_dir.join(name)),
                expected_sha256,
                "{fixture_name}: {name}"
            );
        }
        let report = test_archive(&archive_path, "").expect("校验");
        assert!(
            report.failures.is_empty(),
            "{fixture_name}: {:?}",
            report.failures
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// 1MB 以上的大文件：读流跨多个压缩块与读取跨度，内容逐字节一致；并行度不影响结果
#[test]
fn wim_large_file_across_spans() {
    let dir = temp_dir("wim-spans");
    let archive_path = wim_fixture("spans.wim");
    let expected = wim_huge_payload();
    let mut last_output = dir.join("jobs-1");
    for job_count in [1, 4] {
        let mut engine_options = options(&archive_path, &last_output.to_string_lossy());
        engine_options.jobs = job_count;
        let stats = extract_ok(&engine_options);
        assert_eq!(
            (stats.file_count, stats.size_bytes),
            (1, expected.len() as i64)
        );
        assert_eq!(
            std::fs::read(last_output.join("data/huge.txt")).expect("读文件"),
            expected,
            "jobs={job_count}"
        );
        last_output = dir.join("jobs-4");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// 双镜像：按「N-镜像名/」平铺，两个镜像共用的数据块各落一份
#[test]
fn wim_multi_image() {
    let dir = temp_dir("wim-multi");
    let archive_path = wim_fixture("multi.wim");
    let output_dir = dir.join("out");
    let stats = extract_ok(&options(&archive_path, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (4, 72));
    assert_file_contents(
        &output_dir,
        &[
            ("1-Windows PE/boot.ini", b"[boot loader]\n"),
            (
                "1-Windows PE/Program Files/app.exe",
                b"application payload\n",
            ),
            (
                "2-恢复镜像 2/Program Files/app.exe",
                b"application payload\n",
            ),
            ("2-恢复镜像 2/说明.txt", "镜像二的说明".as_bytes()),
        ],
    );
    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("1-Windows PE/boot.ini".to_string(), false, 14, false),
            ("1-Windows PE/Program Files/".to_string(), true, 0, false),
            (
                "1-Windows PE/Program Files/app.exe".to_string(),
                false,
                20,
                false
            ),
            ("2-恢复镜像 2/Program Files/".to_string(), true, 0, false),
            (
                "2-恢复镜像 2/Program Files/app.exe".to_string(),
                false,
                20,
                false
            ),
            ("2-恢复镜像 2/说明.txt".to_string(), false, 18, false),
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 分卷与损坏：分卷 wim 明说不支持（列出第几卷、共几卷）；截断的报不完整；
/// 数据块翻一个字节 → 校验点名条目、解压删掉写坏的文件
#[test]
fn wim_split_and_damaged() {
    let dir = temp_dir("wim-damaged");

    let split_path = wim_fixture("split.swm");
    let unsupported = "无法读取 wim 归档: 这是分卷 wim 的第 1 卷（共 9 卷）：暂不支持分卷 wim";
    assert_eq!(
        extract_err(&options(&split_path, &dir.join("split").to_string_lossy())),
        unsupported
    );
    let report = test_archive(&split_path, "").expect("校验");
    assert_eq!(report.tested_entries, 0);
    assert_eq!(report.failures, vec![unsupported.to_string()]);

    let truncated_path = dir.join("trunc.wim");
    std::fs::write(
        &truncated_path,
        &std::fs::read(wim_fixture("xpress.wim")).unwrap()[..200],
    )
    .expect("写截断样本");
    let truncated_path = truncated_path.to_string_lossy().into_owned();
    assert_eq!(
        extract_err(&options(
            &truncated_path,
            &dir.join("trunc").to_string_lossy()
        )),
        "无法读取 wim 归档: wim 归档不完整（文件被截断）"
    );

    // random.bin 的数据不可压，原样在归档里：在其中部翻一个字节
    let mut archive_bytes = std::fs::read(wim_fixture("xpress.wim")).unwrap();
    let random_head = wim_pseudorandom_bytes(32);
    let payload_position = byte_position(&archive_bytes, &random_head);
    archive_bytes[payload_position + 100] ^= 0x5A;
    let damaged_path = dir.join("damaged.wim");
    std::fs::write(&damaged_path, &archive_bytes).expect("写损坏样本");
    let damaged_path = damaged_path.to_string_lossy().into_owned();

    let report = test_archive(&damaged_path, "").expect("校验");
    assert_eq!(report.tested_entries, 1);
    assert_eq!(
        report.failures,
        vec!["数据校验失败: random.bin: 数据损坏（SHA-1 校验失败）".to_string()]
    );
    let output_dir = dir.join("out");
    assert_eq!(
        extract_err(&options(&damaged_path, &output_dir.to_string_lossy())),
        "解压失败: 写出 random.bin 失败: 数据损坏（SHA-1 校验失败）"
    );
    // 先解出的那一个留着，写坏的那个删掉
    assert!(output_dir.join("data/big.txt").is_file());
    assert!(!output_dir.join("data/random.bin").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// 手拼样本树里的文件与目录名
const ISO_TEXT_NAME: &str = "hello world.txt";
const ISO_EMPTY_NAME: &str = "empty.bin";
const ISO_CHINESE_NAME: &str = "中文 文件名.txt";
const ISO_LINK_NAME: &str = "link to hello.txt";
const ISO_LONG_DIR_NAME: &str = "long directory name with spaces";
const ISO_DEEP_FILE_NAME: &str = "deep file with a very long name indeed.bin";

/// 手拼样本树里文本文件与二进制文件的字节数
const ISO_TEXT_BYTES: usize = 4160;
const ISO_DEEP_FILE_BYTES: usize = 5000;

/// 多区段文件的切分跨度（文本文件 4160 字节、二进制 5000 字节都被切成两段）
const ISO_EXTENT_BYTES: usize = 4096;

/// iso 的逻辑块字节数（造截断样本时按块切）
const ISO_BLOCK_BYTES: usize = 2048;

/// 真实工具镜像共有的四个文件（三个镜像解出来逐字节相同）的 sha256
const ISO_REAL_HELLO_SHA256: &str =
    "a0084d93ac17aef8c1eb71bb9abc9b95f6f8a5f6dc3cfee58c5c2f079cbf1ed0";
const ISO_REAL_DEEP_FILE_SHA256: &str =
    "e36d3b908c71a90688c3a844579aa2507de44c5bfb7d713c99af61fe09f0cb08";
const ISO_REAL_CHINESE_NAME_SHA256: &str =
    "e5e99f60bcc431a60be8375e05b81224e4e67b65c5fcf02fdf2d70b2bdccb316";
const ISO_REAL_PAYLOAD_SHA256: &str =
    "b2ff3392c2fc4db338dccbc87a7e1c4cf97fdd6c7bed210352f8d546de2882bf";

/// iso 夹具的绝对路径
fn iso_fixture(name: &str) -> String {
    fixture(&format!("iso/{name}"))
}

/// 手拼样本树的文本文件：每行 26 字节 × 160 行
fn iso_text_bytes() -> Vec<u8> {
    b"hello iso line 0123456789\n".repeat(160)
}

/// 手拼样本树的中文名文件
fn iso_chinese_bytes() -> Vec<u8> {
    "iso 夹具：中文与空格路径\n".repeat(2).into_bytes()
}

/// 手拼镜像的样本树：目录、长名与空格、中文名、空文件、相对符号链接、二进制
fn iso_sample_tree() -> IsoDirSpec {
    IsoDirSpec::new(
        "",
        vec![
            file(ISO_TEXT_NAME, &iso_text_bytes()),
            file(ISO_EMPTY_NAME, b""),
            file(ISO_CHINESE_NAME, &iso_chinese_bytes()),
            link(ISO_LINK_NAME, ISO_TEXT_NAME),
            dir(
                ISO_LONG_DIR_NAME,
                vec![dir(
                    "nested",
                    vec![file(
                        ISO_DEEP_FILE_NAME,
                        &wim_pseudorandom_bytes(ISO_DEEP_FILE_BYTES),
                    )],
                )],
            ),
        ],
    )
}

/// 样本树另带一个目标逃出归档根的链接
fn iso_escaping_tree() -> IsoDirSpec {
    IsoDirSpec::new(
        "",
        vec![
            file("a.txt", b"payload\n"),
            link("escaping-link", "../../etc/passwd"),
        ],
    )
}

/// 按样本树拼一个镜像
fn iso_sample_image(joliet: bool, rock_ridge: bool, extent_bytes: Option<usize>) -> Vec<u8> {
    build_image(&IsoImageSpec {
        volume_id: "zpack-iso".to_string(),
        joliet,
        rock_ridge,
        extent_bytes,
        root: iso_sample_tree(),
    })
}

/// 把镜像写到临时目录，返回路径文本
fn write_iso(dir: &std::path::Path, name: &str, image: &[u8]) -> String {
    let path = dir.join(name);
    std::fs::write(&path, image).expect("写镜像");
    path.to_string_lossy().into_owned()
}

/// 断言路径是符号链接、目标正确
fn assert_symlink(path: &std::path::Path, expected_target: &str) {
    assert!(
        path.symlink_metadata()
            .expect("读链接")
            .file_type()
            .is_symlink(),
        "{} 应是符号链接",
        path.display()
    );
    assert_eq!(
        std::fs::read_link(path)
            .expect("读链接目标")
            .to_string_lossy(),
        expected_target,
        "{}",
        path.display()
    );
}

/// 文件的权限位
#[cfg(unix)]
fn file_mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .expect("读属性")
        .permissions()
        .mode()
        & 0o777
}

/// 手拼镜像各形态解出来的文件：(路径, 内容)；内容 `None` = 符号链接
fn iso_expected_files(plain_names: bool, link_is_file: bool) -> Vec<(String, Option<Vec<u8>>)> {
    let names: [&str; 7] = if plain_names {
        [
            "HELLO_WORLD.TXT",
            "EMPTY.BIN",
            "________________.TXT",
            "LINK_TO_HELLO.TXT",
            "LONG_DIRECTORY_NAME_WITH_SPACES",
            "NESTED",
            "DEEP_FILE_WITH_A_VERY_LONG_NAME_INDEED.BIN",
        ]
    } else {
        [
            ISO_TEXT_NAME,
            ISO_EMPTY_NAME,
            ISO_CHINESE_NAME,
            ISO_LINK_NAME,
            ISO_LONG_DIR_NAME,
            "nested",
            ISO_DEEP_FILE_NAME,
        ]
    };
    let [
        text_name,
        empty_name,
        chinese_name,
        link_name,
        long_dir_name,
        nested_name,
        deep_name,
    ] = names;
    vec![
        (text_name.to_string(), Some(iso_text_bytes())),
        (empty_name.to_string(), Some(Vec::new())),
        (chinese_name.to_string(), Some(iso_chinese_bytes())),
        (link_name.to_string(), link_is_file.then_some(Vec::new())),
        (
            format!("{long_dir_name}/{nested_name}/{deep_name}"),
            Some(wim_pseudorandom_bytes(ISO_DEEP_FILE_BYTES)),
        ),
    ]
}

/// 写出 `core/testdata/iso` 里手拼的两个夹具（真实工具造的三个见该目录的 make-iso-fixtures.sh）：
/// `ZPACK_WRITE_ISO_FIXTURES=1 cargo test -p rust-core write_iso_fixtures -- --ignored`
/// （`ZPACK_WRITE_ISO_FIXTURES_DIR` 可改输出目录）
#[test]
#[ignore]
fn write_iso_fixtures() {
    assert_eq!(
        std::env::var("ZPACK_WRITE_ISO_FIXTURES").as_deref(),
        Ok("1"),
        "重写入库夹具需要显式设置 ZPACK_WRITE_ISO_FIXTURES=1"
    );
    let out_dir = std::env::var("ZPACK_WRITE_ISO_FIXTURES_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| fixture_dir().join("iso"));
    std::fs::create_dir_all(&out_dir).expect("建夹具目录");
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(out_dir.join(name), bytes)
            .unwrap_or_else(|write_err| panic!("写 {name}: {write_err}"));
    };
    write(
        "multi.iso",
        &iso_sample_image(false, true, Some(ISO_EXTENT_BYTES)),
    );
    write(
        "escaping.iso",
        &build_image(&IsoImageSpec {
            volume_id: "zpack-escaping".to_string(),
            joliet: false,
            rock_ridge: true,
            extent_bytes: None,
            root: iso_escaping_tree(),
        }),
    );
}

// ── iso 单测 ──

/// bsdtar 与 hdiutil 造的三个镜像：五个文件解出来逐字节相同；符号链接在纯 Rock Ridge、
/// Rock Ridge + Joliet、hdiutil（目标写在文件内容里）三种形态下都按链接落地；
/// Rock Ridge 的权限位生效（bsdtar 记的是 444）
#[test]
fn iso_real_tool_images() {
    let dir = temp_dir("iso-real");
    // (镜像, 根前缀, 普通文件的权限位, 目录条目数)
    for (name, prefix, file_mode, dir_count) in [
        ("rr.iso", "src", 0o444, 4),
        ("rr-joliet.iso", "src", 0o444, 4),
        ("hdi-joliet.iso", "", 0o644, 3),
    ] {
        let archive_path = iso_fixture(name);
        let output_dir = dir.join(name);
        let stats = extract_ok(&options(&archive_path, &output_dir.to_string_lossy()));
        assert_eq!(
            (stats.file_count, stats.size_bytes, stats.skipped),
            (6, 10230, 0),
            "{name}"
        );
        let root = output_dir.join(prefix);
        for (relative, expected_sha256) in [
            ("hello world.txt", ISO_REAL_HELLO_SHA256),
            (
                "long directory name with spaces/nested/deep file with a very long name indeed.bin",
                ISO_REAL_DEEP_FILE_SHA256,
            ),
            ("中文 文件名.txt", ISO_REAL_CHINESE_NAME_SHA256),
            ("资料 目录/载荷 文件.txt", ISO_REAL_PAYLOAD_SHA256),
        ] {
            assert_eq!(
                sha256_of(&root.join(relative)),
                expected_sha256,
                "{name}: {relative}"
            );
        }
        assert!(
            std::fs::read(root.join("empty.bin"))
                .expect("空文件")
                .is_empty(),
            "{name}"
        );
        let link_path = root.join("link to hello.txt");
        assert_symlink(&link_path, "hello world.txt");
        assert_eq!(
            std::fs::read_to_string(&link_path)
                .expect("顺着链接读")
                .len(),
            5120,
            "{name}"
        );
        #[cfg(unix)]
        assert_eq!(
            file_mode_of(&root.join("hello world.txt")),
            file_mode,
            "{name}"
        );

        let info = list_archive(&archive_path, "").expect("列出内容");
        assert_eq!((info.file_count, info.dir_count), (6, dir_count), "{name}");
        let report = test_archive(&archive_path, "").expect("校验");
        assert_eq!(
            (report.format, report.tested_entries, report.failures.len()),
            ("iso", 6, 0),
            "{name}"
        );
    }
    // 列表：Joliet 树的名字（中文、空格、小写都保住）、目录补尾斜杠、链接的尺寸是目标的长度
    let names_of = |name: &str| {
        listed_entries(&iso_fixture(name), "")
            .into_iter()
            .map(|(entry_name, ..)| entry_name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names_of("rr-joliet.iso"),
        vec![
            "src/",
            "src/empty.bin",
            "src/hello world.txt",
            "src/link to hello.txt",
            "src/long directory name with spaces/",
            "src/long directory name with spaces/nested/",
            "src/long directory name with spaces/nested/deep file with a very long name indeed.bin",
            "src/中文 文件名.txt",
            "src/资料 目录/",
            "src/资料 目录/载荷 文件.txt",
        ]
    );
    assert_eq!(
        names_of("hdi-joliet.iso").first(),
        Some(&"empty.bin".to_string())
    );
    // 散装镜像（hdiutil 不带 src 这一层）智能解压时以归档基名定根
    let scattered = [ScannedEntry {
        clean_name: GoStr::from("empty.bin"),
        is_dir_entry: false,
    }];
    let root = super::common::resolve_target_root("", "/archives/hdi-joliet.iso", &scattered)
        .expect("定根");
    assert!(root.ends_with("/hdi-joliet"), "根目录名不该带 .iso: {root}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// 手拼镜像的六种形态：纯 ISO 9660（名字大写、空格与中文换成下划线）、只带 Joliet、只带
/// Rock Ridge、两者都有、多区段文件（按 4096 字节切开，带 / 不带 Joliet）——文件内容逐字节
/// 相同；链接在带 Rock Ridge 的镜像里是符号链接，在 Joliet 树里是空文件；并行度不影响结果
#[test]
fn iso_crafted_variants() {
    let dir = temp_dir("iso-crafted");
    let mut multi_path = String::new();
    // (形态, Joliet, Rock Ridge, 区段跨度, ISO 层的名字, 链接是空文件)
    for (variant, joliet, rock_ridge, extent_bytes, plain_names, link_is_file) in [
        ("plain", false, false, None, true, true),
        ("joliet", true, false, None, false, true),
        ("rr", false, true, None, false, false),
        ("rr-joliet", true, true, None, false, false),
        ("multi", false, true, Some(ISO_EXTENT_BYTES), false, false),
        (
            "multi-joliet",
            true,
            true,
            Some(ISO_EXTENT_BYTES),
            false,
            false,
        ),
    ] {
        let image = iso_sample_image(joliet, rock_ridge, extent_bytes);
        let archive_path = write_iso(&dir, &format!("{variant}.iso"), &image);
        if variant == "multi" {
            multi_path = archive_path.clone();
        }
        let expected = iso_expected_files(plain_names, link_is_file);
        let expected_bytes = ISO_TEXT_BYTES + ISO_DEEP_FILE_BYTES + iso_chinese_bytes().len();
        for job_count in [1, 4] {
            let output_dir = dir.join(format!("{variant}-jobs{job_count}"));
            let mut engine_options = options(&archive_path, &output_dir.to_string_lossy());
            engine_options.jobs = job_count;
            let stats = extract_ok(&engine_options);
            assert_eq!(
                (stats.file_count, stats.size_bytes, stats.skipped),
                (5, expected_bytes as i64, 0),
                "{variant}"
            );
            for (relative, content) in &expected {
                let path = output_dir.join(relative);
                match content {
                    Some(bytes) => assert_eq!(
                        std::fs::read(&path).expect("读文件"),
                        *bytes,
                        "{variant}: {relative}"
                    ),
                    None => assert_symlink(&path, ISO_TEXT_NAME),
                }
            }
        }
        let report = test_archive(&archive_path, "").expect("校验");
        assert_eq!(
            (report.tested_entries, report.failures.len()),
            (5, 0),
            "{variant}"
        );
    }
    // 多区段文件只列一条、尺寸是各段之和
    assert_eq!(
        listed_entries(&multi_path, ""),
        vec![
            (ISO_TEXT_NAME.to_string(), false, 4160, false),
            (ISO_EMPTY_NAME.to_string(), false, 0, false),
            (ISO_CHINESE_NAME.to_string(), false, 70, false),
            (ISO_LINK_NAME.to_string(), false, 15, false),
            (format!("{ISO_LONG_DIR_NAME}/"), true, 0, false),
            (format!("{ISO_LONG_DIR_NAME}/nested/"), true, 0, false),
            (
                format!("{ISO_LONG_DIR_NAME}/nested/{ISO_DEEP_FILE_NAME}"),
                false,
                5000,
                false
            ),
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 安全与损坏：链接目标逃出归档根 → 动工之前就拒绝并点名；文件数据被截 → 校验点名条目、
/// 解压删掉写坏的文件；整段数据不在了 / 头被截 / 伪头 → 打不开的文案
#[test]
fn iso_unsafe_links_and_damaged_images() {
    let scratch = temp_dir("iso-damaged");

    // (链接所在, 链接名, 目标, 报错里点名的条目)
    for (parent, link_name, target, named) in [
        ("", "escaping-link", "../../etc/passwd", "escaping-link"),
        ("d", "up-and-away", "../..", "d/up-and-away"),
        ("", "abs-link", "/etc/hosts", "abs-link"),
    ] {
        let entries = vec![link(link_name, target)];
        let root_entries = if parent.is_empty() {
            entries
        } else {
            vec![dir(parent, entries)]
        };
        let archive_path = write_iso(
            &scratch,
            "unsafe.iso",
            &build_image(&IsoImageSpec {
                volume_id: "zpack-unsafe-link".to_string(),
                joliet: false,
                rock_ridge: true,
                extent_bytes: None,
                root: IsoDirSpec {
                    name: String::new(),
                    entries: root_entries,
                },
            }),
        );
        let output_dir = scratch.join(format!("unsafe-{link_name}"));
        assert_eq!(
            extract_err(&options(&archive_path, &output_dir.to_string_lossy())),
            format!("归档含不安全符号链接: {named} -> {target}"),
            "{link_name}"
        );
        assert!(!output_dir.exists(), "不安全的链接在动工之前就拒绝");
    }
    // 往上一级再回来的相对链接是安全的
    let nested_link = write_iso(
        &scratch,
        "nested-link.iso",
        &build_image(&IsoImageSpec {
            volume_id: "zpack-nested-link".to_string(),
            joliet: false,
            rock_ridge: true,
            extent_bytes: None,
            root: IsoDirSpec {
                name: String::new(),
                entries: vec![
                    file("a.txt", b"payload\n"),
                    dir("d", vec![link("to-a", "../a.txt")]),
                ],
            },
        }),
    );
    let output_dir = scratch.join("nested-link");
    let stats = extract_ok(&options(&nested_link, &output_dir.to_string_lossy()));
    // 链接也算一个条目（同 wim / 7z）
    assert_eq!((stats.file_count, stats.size_bytes), (2, 8));
    assert_symlink(&output_dir.join("d/to-a"), "../a.txt");

    // 多区段文件的末段（904 字节）在镜像的最后：截掉后一半
    let image = iso_sample_image(false, true, Some(ISO_EXTENT_BYTES));
    let deep_name = format!("{ISO_LONG_DIR_NAME}/nested/{ISO_DEEP_FILE_NAME}");
    let last_extent_len = ISO_DEEP_FILE_BYTES - ISO_EXTENT_BYTES;
    let truncated_path = scratch.join("truncated.iso");
    std::fs::write(&truncated_path, &image[..image.len() - last_extent_len / 2])
        .expect("写截断样本");
    let truncated_path = truncated_path.to_string_lossy().into_owned();
    let report = test_archive(&truncated_path, "").expect("校验");
    assert_eq!(
        (report.format, report.tested_entries, report.failures.len()),
        ("iso", 4, 1)
    );
    assert_eq!(
        report.failures,
        vec![format!(
            "数据校验失败: {deep_name}: iso 归档不完整（文件被截断）"
        )]
    );
    let output_dir = scratch.join("truncated");
    assert_eq!(
        extract_err(&options(&truncated_path, &output_dir.to_string_lossy())),
        format!("解压失败: 写出 {deep_name} 失败: iso 归档不完整（文件被截断）")
    );
    // 排在前面的文件照常解出，写坏的删掉
    assert!(output_dir.join(ISO_TEXT_NAME).is_file());
    assert!(!output_dir.join(&deep_name).exists());

    // 末段整个不在了（区段的起点落到镜像之外）
    let missing_path = scratch.join("missing-extent.iso");
    std::fs::write(&missing_path, &image[..image.len() - last_extent_len]).expect("写截断样本");
    let missing_path = missing_path.to_string_lossy().into_owned();
    let open_failure = "无法读取 iso 归档: iso 归档不完整（文件被截断）";
    assert_eq!(
        extract_err(&options(
            &missing_path,
            &scratch.join("missing").to_string_lossy()
        )),
        open_failure
    );
    let report = test_archive(&missing_path, "").expect("校验");
    assert_eq!(report.tested_entries, 0);
    assert_eq!(report.failures, vec![open_failure.to_string()]);

    // 头的三种坏法：描述符被截（魔数刚过就没了）、主描述符被换成别种描述符、伪头（魔数对、其余全零）
    let descriptor_at = 16 * ISO_BLOCK_BYTES;
    let cut_path = scratch.join("cut.iso");
    std::fs::write(&cut_path, &image[..descriptor_at + 100]).expect("写截断样本");
    let mut retyped = image.clone();
    retyped[descriptor_at] = 3;
    let mut fake = vec![0u8; descriptor_at + ISO_BLOCK_BYTES];
    fake[descriptor_at] = 1;
    fake[descriptor_at + 1..descriptor_at + 6].copy_from_slice(b"CD001");
    let fake_path = write_iso(&scratch, "fake.iso", &fake);
    let fake_failure = extract_err(&options(
        &fake_path,
        &scratch.join("fake").to_string_lossy(),
    ));
    assert!(
        fake_failure.starts_with("无法读取 iso 归档: "),
        "伪头的文案: {fake_failure}"
    );
    for (bad_path, failure_text) in [
        (
            cut_path.to_string_lossy().into_owned(),
            "无法读取 iso 归档: iso 归档不完整（文件被截断）".to_string(),
        ),
        (
            write_iso(&scratch, "retyped.iso", &retyped),
            "无法读取 iso 归档: 找不到主卷描述符".to_string(),
        ),
        (fake_path, fake_failure),
    ] {
        let output_dir = scratch.join("bad-header");
        assert_eq!(
            extract_err(&options(&bad_path, &output_dir.to_string_lossy())),
            failure_text,
            "{bad_path}"
        );
        assert_eq!(
            test_archive(&bad_path, "").expect("校验").failures,
            vec![failure_text],
            "{bad_path}"
        );
        assert!(!output_dir.exists(), "头坏了什么都不写");
    }
    std::fs::remove_dir_all(&scratch).unwrap();
}

// ══ ar ══

/// ar 夹具的绝对路径
fn ar_fixture(name: &str) -> String {
    fixture(&format!("ar/{name}"))
}

/// 把归档写到临时目录，返回路径文本
fn write_archive(scratch: &std::path::Path, name: &str, bytes: &[u8]) -> String {
    let path = scratch.join(name);
    std::fs::write(&path, bytes).expect("写归档");
    path.to_string_lossy().into_owned()
}

/// 手拼的 gnu.ar 的三个成员与手拼的 bsd.ar 的五个成员（入库夹具由它们生成，单测也拿它们回环）
fn gnu_sample() -> Vec<GnuMember> {
    vec![
        gnu_member("short.o", b"short\n"),
        GnuMember {
            name: "a-very-long-member-name-goes-here.bin".to_string(),
            data: b"long name data".to_vec(),
            mode: "755",
        },
        GnuMember {
            name: "with space.txt".to_string(),
            data: b"sp".to_vec(),
            mode: "600",
        },
    ]
}

fn bsd_sample() -> Vec<BsdMember> {
    vec![
        bsd_member(b"plain.txt", b"bsd body\n"),
        BsdMember {
            name: b"trailing space ".to_vec(),
            data: b"ts".to_vec(),
            mode: "100644",
        },
        bsd_member("载荷 文件.txt".as_bytes(), "目录里的中文文件\n".as_bytes()),
        BsdMember {
            name: b"exec.sh".to_vec(),
            data: b"#!/bin/sh\necho hi\n".to_vec(),
            mode: "100755",
        },
        bsd_member(b"odd.bin", b"x"),
    ]
}

/// 入库的三个样本：GNU 系的 basic.ar（长名表 + `/N`，中文名）与 gnu.ar（符号表 + 长名表 + 带空格的
/// 名字、755 与 600 权限）、macOS 的 ar 造的 bsd.ar（`#1/N`：带空格的名字、中文名、执行位、奇数长度的
/// 成员）。符号表与长名表不成文件；内容与 `ar x` 解出的树逐字节一致（含权限位）
#[test]
fn ar_repository_samples() {
    let dir = temp_dir("ar-samples");

    let basic = ar_fixture("basic.ar");
    assert_eq!(
        listed_entries(&basic, ""),
        vec![
            ("载荷 文件.txt".to_string(), false, 28, false),
            ("b.dat".to_string(), false, 8, false),
            (
                "long-name-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx.txt".to_string(),
                false,
                17,
                false
            ),
        ]
    );
    let output_dir = dir.join("basic");
    let stats = extract_ok(&options(&basic, &output_dir.to_string_lossy()));
    assert_eq!(
        (stats.file_count, stats.size_bytes, stats.skipped),
        (3, 53, 0)
    );
    for (name, expected_sha256) in [
        (
            "b.dat",
            "f8c1ccc7df7243da4740c5b7875f88b70e3f935d99c7b37a5f7239d152d994e6",
        ),
        (
            "long-name-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx.txt",
            "8a51c63189b07318dccded24bd88dccd32c3c2cf56b1aaa40e4f459a443de118",
        ),
        (
            "载荷 文件.txt",
            "37ad5b6a8758bd803ad8f3450752cd4861f5714e16b24f0194816273fd7b6e89",
        ),
    ] {
        assert_eq!(sha256_of(&output_dir.join(name)), expected_sha256, "{name}");
    }
    let report = test_archive(&basic, "").expect("校验");
    assert_eq!(
        (report.format, report.tested_entries, report.failures.len()),
        ("ar", 3, 0)
    );

    let gnu = ar_fixture("gnu.ar");
    assert_eq!(
        listed_entries(&gnu, ""),
        vec![
            ("short.o".to_string(), false, 6, false),
            (
                "a-very-long-member-name-goes-here.bin".to_string(),
                false,
                14,
                false
            ),
            ("with space.txt".to_string(), false, 2, false),
        ]
    );
    let output_dir = dir.join("gnu");
    let stats = extract_ok(&options(&gnu, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (3, 22));
    assert_file_contents(
        &output_dir,
        &[
            ("short.o", b"short\n"),
            ("a-very-long-member-name-goes-here.bin", b"long name data"),
            ("with space.txt", b"sp"),
        ],
    );
    #[cfg(unix)]
    {
        assert_eq!(file_mode_of(&output_dir.join("short.o")), 0o644);
        assert_eq!(
            file_mode_of(&output_dir.join("a-very-long-member-name-goes-here.bin")),
            0o755
        );
        assert_eq!(file_mode_of(&output_dir.join("with space.txt")), 0o600);
    }
    assert_eq!(
        test_archive(&gnu, "").expect("校验").tested_entries,
        3,
        "符号表与长名表不算条目"
    );

    let bsd = ar_fixture("bsd.ar");
    assert_eq!(
        listed_entries(&bsd, ""),
        vec![
            ("plain.txt".to_string(), false, 9, false),
            ("trailing space ".to_string(), false, 2, false),
            ("载荷 文件.txt".to_string(), false, 25, false),
            ("exec.sh".to_string(), false, 18, false),
            ("odd.bin".to_string(), false, 1, false),
        ]
    );
    let output_dir = dir.join("bsd");
    let stats = extract_ok(&options(&bsd, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (5, 55));
    assert_file_contents(
        &output_dir,
        &[
            ("plain.txt", b"bsd body\n"),
            // BSD 名字尾部的空格照留
            ("trailing space ", b"ts"),
            ("载荷 文件.txt", "目录里的中文文件\n".as_bytes()),
            ("exec.sh", b"#!/bin/sh\necho hi\n"),
            ("odd.bin", b"x"),
        ],
    );
    #[cfg(unix)]
    assert_eq!(file_mode_of(&output_dir.join("exec.sh")), 0o755);

    // 散装归档智能解压时以归档基名定根（不带 .ar）
    let scattered = [ScannedEntry {
        clean_name: GoStr::from("b.dat"),
        is_dir_entry: false,
    }];
    let root =
        super::common::resolve_target_root("", "/archives/basic.ar", &scattered).expect("定根");
    assert!(root.ends_with("/basic"), "根目录名不该带 .ar: {root}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// 写出 `core/testdata/ar` 里手拼的 GNU 系夹具（系统工具造的 bsd.ar 见同目录的 make-ar-fixtures.sh）：
/// `ZPACK_WRITE_AR_FIXTURES=1 cargo test -p rust-core write_ar_fixtures -- --ignored`
/// （`ZPACK_WRITE_AR_FIXTURES_DIR` 可改输出目录）
#[test]
#[ignore]
fn write_ar_fixtures() {
    assert_eq!(
        std::env::var("ZPACK_WRITE_AR_FIXTURES").as_deref(),
        Ok("1"),
        "重写入库夹具需要显式设置 ZPACK_WRITE_AR_FIXTURES=1"
    );
    let out_dir = std::env::var("ZPACK_WRITE_AR_FIXTURES_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| fixture_dir().join("ar"));
    std::fs::create_dir_all(&out_dir).expect("建夹具目录");
    std::fs::write(out_dir.join("gnu.ar"), gnu_archive(&gnu_sample()))
        .unwrap_or_else(|write_err| panic!("写 gnu.ar: {write_err}"));
}

/// 手拼样本的边角：符号表与长名表不成文件（GNU 的 `/`、`/SYM64/`、`/ARFILENAMES/`，BSD 的
/// `__.SYMDEF SORTED`）；长名以换行或 NUL 结尾、带不带尾斜杠都认；名为 `.` 的成员跳过；GBK 的长名
/// 照 GBK 解并记日志；权限字段两头的空白（BSD 的写法）不算
#[test]
fn ar_crafted_variants() {
    let scratch = temp_dir("ar-crafted");

    // GNU：符号表 + 长名表（超过 15 字节或带空格的名字走表）+ 短名
    let gnu = write_archive(&scratch, "gnu.ar", &gnu_archive(&gnu_sample()));
    let output_dir = scratch.join("gnu");
    let stats = extract_ok(&options(&gnu, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (3, 22));
    assert_file_contents(
        &output_dir,
        &[
            ("short.o", b"short\n"),
            ("a-very-long-member-name-goes-here.bin", b"long name data"),
            ("with space.txt", b"sp"),
        ],
    );

    // BSD：带符号表
    let bsd = write_archive(&scratch, "bsd.ar", &bsd_archive(true, &bsd_sample()));
    let output_dir = scratch.join("bsd");
    let stats = extract_ok(&options(&bsd, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (5, 55));
    assert!(output_dir.join("exec.sh").is_file());
    assert!(!output_dir.join("__.SYMDEF SORTED").exists());

    // 各种符号表 / 长名表的写法
    let mut archive = AR_MAGIC.to_vec();
    archive.extend(member(b"/", &[0u8; 8], b"644"));
    archive.extend(member(b"/SYM64/", &[0u8; 16], b"644"));
    archive.extend(member(
        b"/ARFILENAMES/",
        b"no-slash.txt\nwith/slash.txt/\0",
        b"644",
    ));
    archive.extend(member(b"/0", b"one", b"644")); // 换行结尾、不带斜杠
    archive.extend(member(b"/13", b"two", b"644")); // NUL 结尾、带斜杠
    archive.extend(member(b"./", b"ignored", b"644")); // 名为 `.` 的成员跳过
    archive.extend(member(b"empty/", b"", b"644"));
    archive.extend(member(b"spaced.bin", b"sp", b"  755   "));
    let tables = write_archive(&scratch, "tables.ar", &archive);
    assert_eq!(
        listed_entries(&tables, ""),
        vec![
            ("no-slash.txt".to_string(), false, 3, false),
            ("with/slash.txt".to_string(), false, 3, false),
            ("empty".to_string(), false, 0, false),
            ("spaced.bin".to_string(), false, 2, false),
        ]
    );
    let output_dir = scratch.join("tables");
    extract_ok(&options(&tables, &output_dir.to_string_lossy()));
    assert_file_contents(
        &output_dir,
        &[
            ("no-slash.txt", b"one"),
            ("with/slash.txt", b"two"),
            ("empty", b""),
            ("spaced.bin", b"sp"),
        ],
    );
    #[cfg(unix)]
    assert_eq!(file_mode_of(&output_dir.join("spaced.bin")), 0o755);

    // GBK 的长名：按 GBK 解，记一条日志
    let mut archive = AR_MAGIC.to_vec();
    archive.extend(member(b"//", b"\xd6\xd0\xce\xc4.txt/\n", b"644"));
    archive.extend(member(b"/0", b"gbk payload", b"644"));
    let gbk = write_archive(&scratch, "gbk.ar", &archive);
    let (sink, lines) = log_collector();
    let output_dir = scratch.join("gbk");
    let stats = extract(&options(&gbk, &output_dir.to_string_lossy()), Some(sink)).expect("解压");
    assert_eq!((stats.file_count, stats.size_bytes), (1, 11));
    assert_file_contents(&output_dir, &[("中文.txt", b"gbk payload")]);
    let logged = lines.lock().expect("日志锁").clone();
    assert!(
        logged
            .iter()
            .any(|line| line.starts_with("条目名按 GBK 解码: ")),
        "缺少 GBK 解码日志: {logged:?}"
    );
    std::fs::remove_dir_all(scratch).unwrap();
}

/// 安全与损坏：不安全的路径 / 重名的成员动工前拒绝；数据被截 → 校验点名条目、解压删掉写坏的文件；
/// 条目头被截 / 边界符坏 / 尺寸非法 / BSD 名前缀非法 / 长名索引越界 → 打不开的文案；末尾的填充不碍事
#[test]
fn ar_unsafe_and_damaged() {
    let scratch = temp_dir("ar-damaged");

    let unsafe_archive = write_archive(
        &scratch,
        "unsafe.ar",
        &gnu_archive(&[GnuMember {
            name: "../evil.txt".to_string(),
            data: b"evil".to_vec(),
            mode: "644",
        }]),
    );
    let output_dir = scratch.join("unsafe");
    assert_eq!(
        extract_err(&options(&unsafe_archive, &output_dir.to_string_lossy())),
        "归档含不安全路径: ../evil.txt"
    );
    assert!(!output_dir.exists(), "不安全的路径在动工之前就拒绝");

    let duplicated = write_archive(
        &scratch,
        "dup.ar",
        &gnu_archive(&[gnu_member("dup.txt", b"one"), gnu_member("dup.txt", b"two")]),
    );
    assert_eq!(
        extract_err(&options(
            &duplicated,
            &scratch.join("dup").to_string_lossy()
        )),
        "归档含重复条目名: dup.txt"
    );

    // 末尾那个成员的数据缺了：前面两个照解，写坏的删掉
    let whole = gnu_archive(&gnu_sample());
    let truncated = write_archive(&scratch, "truncated.ar", &whole[..whole.len() - 2]);
    let report = test_archive(&truncated, "").expect("校验");
    assert_eq!(report.tested_entries, 2);
    assert_eq!(
        report.failures,
        vec!["数据校验失败: with space.txt: ar 归档不完整（文件被截断）".to_string()]
    );
    let output_dir = scratch.join("truncated");
    assert_eq!(
        extract_err(&options(&truncated, &output_dir.to_string_lossy())),
        "解压失败: 写出 with space.txt 失败: ar 归档不完整（文件被截断）"
    );
    assert!(output_dir.join("short.o").is_file());
    assert!(!output_dir.join("with space.txt").exists());
    // 只缺了补齐的那一个字节（odd.bin 是奇数长度）：不算坏；末尾多出来一个填充的换行也不算
    let bsd_whole = bsd_archive(false, &bsd_sample());
    let padded = write_archive(
        &scratch,
        "padded.ar",
        &[&bsd_whole[..bsd_whole.len() - 1], b"\n"].concat(),
    );
    assert_eq!(test_archive(&padded, "").expect("校验").tested_entries, 5);
    assert_eq!(
        extract_ok(&options(&padded, &scratch.join("padded").to_string_lossy())).file_count,
        5
    );

    // 头读不出、读不全、字段坏的几种：解压与校验给出同一句文案，什么都不写
    let open_failure = "无法读取 ar 归档: ar 归档不完整（文件被截断）";
    let mut partial_header = whole.clone();
    partial_header.extend_from_slice(b"with space.txt  0"); // 末尾多出半个头
    let mut bad_marker = whole.clone();
    bad_marker[8 + 58] = b'x';
    let mut bad_size = whole.clone();
    bad_size[8 + 48..8 + 58].copy_from_slice(b"abcdefghij");
    let mut cut_table = AR_MAGIC.to_vec();
    cut_table.extend(member(b"//", &[0u8; 40], b"644"));
    cut_table.truncate(cut_table.len() - 20);
    // 符号表的头在、数据只读到一半：不是空归档，是不完整
    let mut cut_symbol_table = AR_MAGIC.to_vec();
    cut_symbol_table.extend(member(b"/", &[0u8; 8], b"644"));
    cut_symbol_table.truncate(AR_MAGIC.len() + 60 + 2);
    let mut missing_table = AR_MAGIC.to_vec();
    missing_table.extend(member(b"/0", b"data", b"644"));
    let mut out_of_range = AR_MAGIC.to_vec();
    out_of_range.extend(member(b"//", b"short/\n", b"644"));
    out_of_range.extend(member(b"/99", b"data", b"644"));
    let mut bad_index = AR_MAGIC.to_vec();
    bad_index.extend(member(b"/abc", b"data", b"644"));
    let mut bad_prefix = AR_MAGIC.to_vec();
    bad_prefix.extend(member(b"#1/abc", b"data", b"644"));
    let mut long_prefix = AR_MAGIC.to_vec();
    long_prefix.extend(member(b"#1/99", b"data", b"644"));
    for (name, bytes, failure_text) in [
        ("partial-header.ar", partial_header, open_failure),
        (
            "bad-marker.ar",
            bad_marker,
            "无法读取 ar 归档: 条目头边界符不符",
        ),
        ("bad-size.ar", bad_size, "无法读取 ar 归档: 条目尺寸非法"),
        ("cut-table.ar", cut_table, open_failure),
        ("cut-symbol-table.ar", cut_symbol_table, open_failure),
        (
            "missing-table.ar",
            missing_table,
            "无法读取 ar 归档: 长名索引越界",
        ),
        (
            "out-of-range.ar",
            out_of_range,
            "无法读取 ar 归档: 长名索引越界",
        ),
        ("bad-index.ar", bad_index, "无法读取 ar 归档: 长名索引非法"),
        (
            "bad-prefix.ar",
            bad_prefix,
            "无法读取 ar 归档: BSD 名前缀非法",
        ),
        (
            "long-prefix.ar",
            long_prefix,
            "无法读取 ar 归档: BSD 名前缀非法",
        ),
    ] {
        let bad = write_archive(&scratch, name, &bytes);
        let output_dir = scratch.join("bad");
        assert_eq!(
            extract_err(&options(&bad, &output_dir.to_string_lossy())),
            failure_text,
            "{name}"
        );
        assert_eq!(
            test_archive(&bad, "").expect("校验").failures,
            vec![failure_text],
            "{name}"
        );
        assert!(!output_dir.exists(), "{name}: 头坏了什么都不写");
    }
    std::fs::remove_dir_all(scratch).unwrap();
}

// ══ asar ══

/// 手拼样本：目录树、执行位、共用数据区的文件、空目录、unpacked 文件与目录、链接、逐块 SHA-256。
/// 解出的内容逐字节正确，unpacked 的从兄弟目录读，并行度不影响结果
#[test]
fn asar_crafted_variants() {
    let scratch = temp_dir("asar-crafted");
    let mut main_js = asar_file("app/main.js", b"console.log('hello asar');\n");
    main_js.executable = true;
    main_js.integrity = true;
    // 与 logo.txt 内容相同的文件：共用同一个偏移（Electron 的去重）
    let mut copy_txt = asar_file("app/assets/copy.txt", b"second file contents");
    copy_txt.shares_data_with = Some(1);
    let mut chinese_txt = asar_file(
        "app/中文 文件.txt",
        "asar 夹具：中文与空格路径\n".as_bytes(),
    );
    chinese_txt.integrity = true;
    let mut bin_dat = asar_file("big/bin.dat", &wim_pseudorandom_bytes(100));
    bin_dat.integrity = true;
    let mut unpacked_bin = asar_file("unpackdir/data.bin", b"unpacked payload");
    unpacked_bin.unpacked = true;
    // 空文件：Electron 给它记一块「空数据的摘要」
    let mut empty_bin = asar_file("empty.bin", b"");
    empty_bin.integrity = true;
    let chinese_len = chinese_txt.data.len() as i64;
    let sample_spec = AsarSpec {
        files: vec![
            main_js,
            asar_file("app/assets/logo.txt", b"second file contents"),
            copy_txt,
            chinese_txt,
            bin_dat,
            unpacked_bin,
            empty_bin,
        ],
        links: vec![("app/link to main".to_string(), "main.js".to_string())],
        empty_dirs: vec!["emptydir".to_string()],
        raw_files: Vec::new(),
    };
    let archive_path = write_archive(&scratch, "app.asar", &build_asar(&sample_spec));
    // unpacked 的文件在兄弟目录里
    let unpacked_dir = scratch.join("app.asar.unpacked/unpackdir");
    std::fs::create_dir_all(&unpacked_dir).expect("建 unpacked 目录");
    std::fs::write(unpacked_dir.join("data.bin"), b"unpacked payload").expect("写 unpacked 文件");

    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("app/".to_string(), true, 0, false),
            ("app/main.js".to_string(), false, 27, false),
            ("app/assets/".to_string(), true, 0, false),
            ("app/assets/logo.txt".to_string(), false, 20, false),
            ("app/assets/copy.txt".to_string(), false, 20, false),
            ("app/中文 文件.txt".to_string(), false, chinese_len, false),
            ("app/link to main".to_string(), false, 7, false),
            ("big/".to_string(), true, 0, false),
            ("big/bin.dat".to_string(), false, 100, false),
            ("unpackdir/".to_string(), true, 0, false),
            ("unpackdir/data.bin".to_string(), false, 16, false),
            ("empty.bin".to_string(), false, 0, false),
            ("emptydir/".to_string(), true, 0, false),
        ]
    );
    for job_count in [1, 4] {
        let output_dir = scratch.join(format!("out-{job_count}"));
        let mut engine_options = options(&archive_path, &output_dir.to_string_lossy());
        engine_options.jobs = job_count;
        let stats = extract_ok(&engine_options);
        // 7 个文件加 1 个链接；共用数据区的两份各算一份
        assert_eq!(
            (stats.file_count, stats.size_bytes, stats.skipped),
            (8, 27 + 20 + 20 + chinese_len + 100 + 16, 0),
            "jobs={job_count}"
        );
        assert_file_contents(
            &output_dir,
            &[
                ("empty.bin", b""),
                ("app/main.js", b"console.log('hello asar');\n"),
                ("app/assets/logo.txt", b"second file contents"),
                ("app/assets/copy.txt", b"second file contents"),
                (
                    "app/中文 文件.txt",
                    "asar 夹具：中文与空格路径\n".as_bytes(),
                ),
                ("big/bin.dat", &wim_pseudorandom_bytes(100)),
                ("unpackdir/data.bin", b"unpacked payload"),
            ],
        );
        assert_symlink(&output_dir.join("app/link to main"), "main.js");
        assert!(output_dir.join("emptydir").is_dir(), "空目录保留");
        #[cfg(unix)]
        {
            assert_eq!(file_mode_of(&output_dir.join("app/main.js")), 0o755);
            assert_eq!(file_mode_of(&output_dir.join("app/assets/logo.txt")), 0o644);
        }
    }
    let report = test_archive(&archive_path, "").expect("校验");
    assert_eq!(
        (report.format, report.tested_entries, report.failures.len()),
        ("asar", 8, 0)
    );

    // Go 侧手拼夹具的三个长度字段的写法：同一棵目录树，解出来一样
    let compact_dir = scratch.join("compact");
    std::fs::create_dir_all(compact_dir.join("app.asar.unpacked/unpackdir")).expect("建目录");
    std::fs::write(
        compact_dir.join("app.asar.unpacked/unpackdir/data.bin"),
        b"unpacked payload",
    )
    .expect("写 unpacked 文件");
    let compact_archive =
        write_archive(&compact_dir, "app.asar", &build_asar_compact(&sample_spec));
    assert_eq!(
        listed_entries(&compact_archive, ""),
        listed_entries(&archive_path, "")
    );
    let stats = extract_ok(&options(
        &compact_archive,
        &compact_dir.join("out").to_string_lossy(),
    ));
    assert_eq!(
        (stats.file_count, stats.size_bytes),
        (8, 27 + 20 + 20 + chinese_len + 100 + 16)
    );
    assert_eq!(
        test_archive(&compact_archive, "")
            .expect("校验")
            .tested_entries,
        8
    );
    std::fs::remove_dir_all(scratch).unwrap();
}

/// 入库的 electron.asar 的样本：目录树、执行位、共用数据区的文件、空目录、链接、逐块 SHA-256
/// （不带 unpacked 的文件——那要兄弟目录配合）
fn electron_sample_spec() -> AsarSpec {
    let mut main_js = asar_file("app/main.js", b"console.log('hello asar');\n");
    main_js.executable = true;
    main_js.integrity = true;
    let mut copy_txt = asar_file("app/assets/copy.txt", b"second file contents");
    copy_txt.shares_data_with = Some(1);
    let mut chinese_txt = asar_file(
        "app/中文 文件.txt",
        "asar 夹具：中文与空格路径\n".as_bytes(),
    );
    chinese_txt.integrity = true;
    let mut bin_dat = asar_file("big/bin.dat", &wim_pseudorandom_bytes(100));
    bin_dat.integrity = true;
    let mut empty_bin = asar_file("empty.bin", b"");
    empty_bin.integrity = true;
    AsarSpec {
        files: vec![
            main_js,
            asar_file("app/assets/logo.txt", b"second file contents"),
            copy_txt,
            chinese_txt,
            bin_dat,
            empty_bin,
        ],
        links: vec![("app/link to main".to_string(), "main.js".to_string())],
        empty_dirs: vec!["emptydir".to_string()],
        raw_files: Vec::new(),
    }
}

/// 按 Go 侧老写法（三个长度字段）造的样本用的几个文件：普通文件、带执行位的、逐块 SHA-256 保护的
fn go_layout_files() -> Vec<AsarFile> {
    let mut run_sh = asar_file("run.sh", b"#!/bin/sh\necho run\n");
    run_sh.executable = true;
    let mut protected = asar_file("d/protected.bin", &wim_pseudorandom_bytes(100));
    protected.integrity = true;
    vec![asar_file("a.txt", b"alpha\n"), run_sh, protected]
}

/// 空的样本描述
fn plain_spec(files: Vec<AsarFile>) -> AsarSpec {
    AsarSpec {
        files,
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    }
}

/// `core/testdata/asar/go-layout` 的一组样本：Electron 的四个长度字段 Go 的读取器读不了，要在 Go 的
/// 参照上比出链接 / 执行位 / 空目录 / 校验 / 截断 / unpacked 这几处行为，只能按 Go 侧手拼夹具的老写法
/// （三个长度字段）造。`unpacked/` 里那个带兄弟目录（磁盘上的文件比目录里记的大），`unpacked-missing/`
/// 里的没有
fn go_layout_samples() -> Vec<(String, Vec<u8>)> {
    let files = go_layout_files();
    let exec_spec = plain_spec(vec![files[0].clone(), files[1].clone()]);
    let integrity_spec = plain_spec(vec![files[0].clone(), files[2].clone()]);
    let truncated_spec = AsarSpec {
        files: vec![
            files[0].clone(),
            files[2].clone(),
            asar_file("tail.txt", b"tail contents 0123456789"),
        ],
        ..plain_spec(Vec::new())
    };
    let mut unpacked_bin = asar_file("d/data.bin", b"recorded size");
    unpacked_bin.unpacked = true;
    let unpacked_spec = plain_spec(vec![unpacked_bin]);
    let mut link_spec = plain_spec(vec![files[0].clone()]);
    link_spec
        .links
        .push(("link.txt".to_string(), "a.txt".to_string()));
    let mut empty_dir_spec = plain_spec(vec![files[0].clone()]);
    empty_dir_spec.empty_dirs.push("emptydir".to_string());

    let mut flipped = build_asar_compact(&integrity_spec);
    let payload_position = byte_position(&flipped, &wim_pseudorandom_bytes(100)[..16]);
    flipped[payload_position + 30] ^= 0x5A;
    let whole = build_asar_compact(&truncated_spec);

    vec![
        ("exec.asar".to_string(), build_asar_compact(&exec_spec)),
        ("link.asar".to_string(), build_asar_compact(&link_spec)),
        (
            "emptydir.asar".to_string(),
            build_asar_compact(&empty_dir_spec),
        ),
        (
            "integrity.asar".to_string(),
            build_asar_compact(&integrity_spec),
        ),
        ("integrity-flip.asar".to_string(), flipped),
        (
            "truncated.asar".to_string(),
            whole[..whole.len() - 10].to_vec(),
        ),
        (
            "unpacked/app.asar".to_string(),
            build_asar_compact(&unpacked_spec),
        ),
        (
            "unpacked-missing/app.asar".to_string(),
            build_asar_compact(&unpacked_spec),
        ),
    ]
}

/// 写出 `core/testdata/asar/electron.asar`（Electron 的四个长度字段的写法）与 `go-layout/` 的一组
/// （Go 侧老写法，见 [`go_layout_samples`]）：
/// `ZPACK_WRITE_ASAR_FIXTURES=1 cargo test -p rust-core write_asar_fixtures -- --ignored`
/// （`ZPACK_WRITE_ASAR_FIXTURES_DIR` 可改输出目录）
#[test]
#[ignore]
fn write_asar_fixtures() {
    assert_eq!(
        std::env::var("ZPACK_WRITE_ASAR_FIXTURES").as_deref(),
        Ok("1"),
        "重写入库夹具需要显式设置 ZPACK_WRITE_ASAR_FIXTURES=1"
    );
    let out_dir = std::env::var("ZPACK_WRITE_ASAR_FIXTURES_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| fixture_dir().join("asar"));
    std::fs::create_dir_all(&out_dir).expect("建夹具目录");
    std::fs::write(
        out_dir.join("electron.asar"),
        build_asar(&electron_sample_spec()),
    )
    .unwrap_or_else(|write_err| panic!("写 electron.asar: {write_err}"));
    for (name, bytes) in go_layout_samples() {
        let target = out_dir.join("go-layout").join(&name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("建夹具目录");
        }
        std::fs::write(&target, bytes)
            .unwrap_or_else(|write_err| panic!("写 go-layout/{name}: {write_err}"));
    }
    let unpacked_file = out_dir.join("go-layout/unpacked/app.asar.unpacked/d/data.bin");
    std::fs::create_dir_all(unpacked_file.parent().expect("有父目录")).expect("建夹具目录");
    // 磁盘上的文件比目录里记的大（签名、打补丁之后的常态）
    std::fs::write(&unpacked_file, b"patched on disk, longer than recorded")
        .expect("写 unpacked 文件");
}

/// 入库样本 basic.asar（手拼：app/main.js 与 app/assets/logo.txt）；单根归档直落当前目录
#[test]
fn asar_repository_sample() {
    let dir = temp_dir("asar-basic");
    let archive_path = fixture("asar/basic.asar");
    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("app/".to_string(), true, 0, false),
            ("app/main.js".to_string(), false, 35, false),
            ("app/assets/".to_string(), true, 0, false),
            ("app/assets/logo.txt".to_string(), false, 20, false),
        ]
    );
    let output_dir = dir.join("out");
    let stats = extract_ok(&options(&archive_path, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (2, 55));
    assert_eq!(
        sha256_of(&output_dir.join("app/main.js")),
        "59edcf07efa61cc019eee57a0d0ea14dc6efe86a740d9b72e0d36cf08e1f7dc4"
    );
    assert_file_contents(
        &output_dir,
        &[("app/assets/logo.txt", b"second file contents")],
    );
    let report = test_archive(&archive_path, "").expect("校验");
    assert_eq!((report.tested_entries, report.failures.len()), (2, 0));
    // 单根归档（条目自带 app 这一层）：智能解压落在当前目录，不再包一层
    let single_root = [ScannedEntry {
        clean_name: GoStr::from("app/main.js"),
        is_dir_entry: false,
    }];
    let root =
        super::common::resolve_target_root("", "/archives/basic.asar", &single_root).expect("定根");
    assert!(!root.ends_with("/basic"), "单根归档不该再包一层: {root}");

    // Electron 的四个长度字段的写法（Go 的读取器打不开它）
    let archive_path = fixture("asar/electron.asar");
    assert_eq!(
        listed_entries(&archive_path, ""),
        vec![
            ("app/".to_string(), true, 0, false),
            ("app/main.js".to_string(), false, 27, false),
            ("app/assets/".to_string(), true, 0, false),
            ("app/assets/logo.txt".to_string(), false, 20, false),
            ("app/assets/copy.txt".to_string(), false, 20, false),
            ("app/中文 文件.txt".to_string(), false, 36, false),
            ("app/link to main".to_string(), false, 7, false),
            ("big/".to_string(), true, 0, false),
            ("big/bin.dat".to_string(), false, 100, false),
            ("empty.bin".to_string(), false, 0, false),
            ("emptydir/".to_string(), true, 0, false),
        ]
    );
    let output_dir = dir.join("electron");
    let stats = extract_ok(&options(&archive_path, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (7, 203));
    assert_file_contents(
        &output_dir,
        &[
            ("app/main.js", b"console.log('hello asar');\n"),
            ("app/assets/copy.txt", b"second file contents"),
            (
                "app/中文 文件.txt",
                "asar 夹具：中文与空格路径\n".as_bytes(),
            ),
            ("big/bin.dat", &wim_pseudorandom_bytes(100)),
        ],
    );
    assert_symlink(&output_dir.join("app/link to main"), "main.js");
    #[cfg(unix)]
    assert_eq!(file_mode_of(&output_dir.join("app/main.js")), 0o755);
    assert!(output_dir.join("emptydir").is_dir());
    let report = test_archive(&archive_path, "").expect("校验");
    assert_eq!((report.tested_entries, report.failures.len()), (7, 0));
    std::fs::remove_dir_all(dir).unwrap();
}

/// 入库的 `asar/go-layout` 一组（Go 侧老写法的头）：与 Go 参照的每一处行为差异各有一个样本——
/// 执行位、链接、空目录、校验、截断、unpacked
#[test]
fn asar_go_layout_samples() {
    let dir = temp_dir("asar-go-layout");

    let exec = fixture("asar/go-layout/exec.asar");
    let output_dir = dir.join("exec");
    let stats = extract_ok(&options(&exec, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (2, 25));
    #[cfg(unix)]
    assert_eq!(file_mode_of(&output_dir.join("run.sh")), 0o755);

    let link = fixture("asar/go-layout/link.asar");
    let output_dir = dir.join("link");
    let stats = extract_ok(&options(&link, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (2, 6));
    assert_symlink(&output_dir.join("link.txt"), "a.txt");

    let empty_dir = fixture("asar/go-layout/emptydir.asar");
    let output_dir = dir.join("emptydir");
    extract_ok(&options(&empty_dir, &output_dir.to_string_lossy()));
    assert!(output_dir.join("emptydir").is_dir());

    let integrity = fixture("asar/go-layout/integrity.asar");
    assert_eq!(
        test_archive(&integrity, "").expect("校验").tested_entries,
        2
    );
    let output_dir = dir.join("integrity");
    assert_eq!(
        extract_ok(&options(&integrity, &output_dir.to_string_lossy())).file_count,
        2
    );

    let flipped = fixture("asar/go-layout/integrity-flip.asar");
    assert_eq!(
        test_archive(&flipped, "").expect("校验").failures,
        vec!["数据校验失败: d/protected.bin: SHA-256 与目录里记的不符".to_string()]
    );

    let truncated = fixture("asar/go-layout/truncated.asar");
    assert_eq!(
        test_archive(&truncated, "").expect("校验").failures,
        vec!["数据校验失败: tail.txt: asar 归档不完整（文件被截断）".to_string()]
    );

    // unpacked：磁盘上的文件比目录里记的大——解出来的尺寸按磁盘上的算，校验只看在不在
    let unpacked = fixture("asar/go-layout/unpacked/app.asar");
    let output_dir = dir.join("unpacked");
    let stats = extract_ok(&options(&unpacked, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (1, 37));
    assert_eq!(test_archive(&unpacked, "").expect("校验").tested_entries, 1);

    let missing = fixture("asar/go-layout/unpacked-missing/app.asar");
    assert_eq!(test_archive(&missing, "").expect("校验").failures.len(), 1);
    assert!(
        extract_err(&options(&missing, &dir.join("missing").to_string_lossy()))
            .starts_with("解压失败: 写出 d/data.bin 失败: unpacked 条目缺失: ")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// 损坏与安全：数据翻一个字节 → 逐块 SHA-256 点名、解压删掉写坏的文件；数据被截报不完整；
/// unpacked 的文件缺失（尺寸不比）；目录 JSON 非法、偏移非法；不安全的路径 / 链接、重名动工前拒绝
#[test]
fn asar_damaged_and_unsafe() {
    let scratch = temp_dir("asar-damaged");
    let unpacked_path = scratch
        .join("app.asar.unpacked/d")
        .join("data.bin")
        .to_string_lossy()
        .into_owned();

    // 数据翻一个字节：逐块 SHA-256 点名条目
    let mut protected = asar_file("big/bin.dat", &wim_pseudorandom_bytes(100));
    protected.integrity = true;
    let spec = AsarSpec {
        files: vec![asar_file("a.txt", b"aaaaa"), protected],
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    };
    let mut archive = build_asar(&spec);
    let payload_position = byte_position(&archive, &wim_pseudorandom_bytes(100)[..16]);
    archive[payload_position + 30] ^= 0x5A;
    let damaged = write_archive(&scratch, "damaged.asar", &archive);
    let report = test_archive(&damaged, "").expect("校验");
    assert_eq!(report.tested_entries, 1, "{:?}", report.failures);
    assert_eq!(
        report.failures,
        vec!["数据校验失败: big/bin.dat: SHA-256 与目录里记的不符".to_string()]
    );
    let output_dir = scratch.join("damaged");
    assert_eq!(
        extract_err(&options(&damaged, &output_dir.to_string_lossy())),
        "解压失败: 写出 big/bin.dat 失败: SHA-256 与目录里记的不符"
    );
    assert!(output_dir.join("a.txt").is_file());
    assert!(!output_dir.join("big/bin.dat").exists());

    // 数据被截（没记校验信息的文件）
    let spec = AsarSpec {
        files: vec![
            asar_file("a.txt", b"aaaaa"),
            asar_file("b.txt", b"bbbbbbbbbbbbbbbbbbbb"),
            // 排在被截那一段后面的空文件：offset 落在归档尾之外，但它没有数据可截
            asar_file("empty.txt", b""),
        ],
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    };
    let whole = build_asar(&spec);
    let truncated = write_archive(&scratch, "truncated.asar", &whole[..whole.len() - 10]);
    let report = test_archive(&truncated, "").expect("校验");
    assert_eq!(report.tested_entries, 2, "{:?}", report.failures);
    assert_eq!(
        report.failures,
        vec!["数据校验失败: b.txt: asar 归档不完整（文件被截断）".to_string()]
    );
    let output_dir = scratch.join("truncated");
    assert_eq!(
        extract_err(&options(&truncated, &output_dir.to_string_lossy())),
        "解压失败: 写出 b.txt 失败: asar 归档不完整（文件被截断）"
    );
    assert!(output_dir.join("a.txt").is_file());
    assert!(!output_dir.join("b.txt").exists());

    // unpacked：兄弟目录里没有这个文件 / 有但尺寸不对
    let mut unpacked_bin = asar_file("d/data.bin", b"unpacked payload");
    unpacked_bin.unpacked = true;
    let spec = AsarSpec {
        files: vec![unpacked_bin],
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    };
    let unpacked = write_archive(&scratch, "app.asar", &build_asar(&spec));
    let missing = format!("unpacked 条目缺失: {unpacked_path}");
    assert_eq!(
        extract_err(&options(
            &unpacked,
            &scratch.join("unpacked").to_string_lossy()
        )),
        format!("解压失败: 写出 d/data.bin 失败: {missing}")
    );
    assert_eq!(
        test_archive(&unpacked, "").expect("校验").failures,
        vec![format!("数据校验失败: d/data.bin: {missing}")]
    );
    // 在就行，尺寸不比（签名、打补丁之后对不上是常态）：解出来的是磁盘上的实际内容
    std::fs::create_dir_all(scratch.join("app.asar.unpacked/d")).expect("建 unpacked 目录");
    std::fs::write(&unpacked_path, b"abc").expect("写 unpacked 文件");
    let report = test_archive(&unpacked, "").expect("校验");
    assert_eq!((report.tested_entries, report.failures.len()), (1, 0));
    let output_dir = scratch.join("resized");
    let stats = extract_ok(&options(&unpacked, &output_dir.to_string_lossy()));
    assert_eq!((stats.file_count, stats.size_bytes), (1, 3));
    assert_file_contents(&output_dir, &[("d/data.bin", b"abc")]);

    // 目录 JSON 非法 / 偏移非法：开不了档
    let mut bad_json = 4u32.to_le_bytes().to_vec();
    bad_json.extend_from_slice(&16u32.to_le_bytes());
    bad_json.extend_from_slice(&12u32.to_le_bytes());
    bad_json.extend_from_slice(b"{\"files\":   ");
    let json_failure_prefix = "无法读取 asar 归档: 目录 JSON 非法: ";
    let bad_json = write_archive(&scratch, "bad-json.asar", &bad_json);
    let json_failure = extract_err(&options(&bad_json, &scratch.join("json").to_string_lossy()));
    assert!(
        json_failure.starts_with(json_failure_prefix),
        "目录 JSON 非法的文案: {json_failure}"
    );
    assert_eq!(
        test_archive(&bad_json, "").expect("校验").failures,
        vec![json_failure]
    );
    let spec = AsarSpec {
        files: vec![asar_file("a.txt", b"aaaaa")],
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    };
    let mut bad_offset = build_asar(&spec);
    let offset_position = byte_position(&bad_offset, b"\"offset\":\"0\"");
    bad_offset[offset_position + 10] = b'x';
    let bad_offset = write_archive(&scratch, "bad-offset.asar", &bad_offset);
    let offset_failure = "无法读取 asar 归档: 条目偏移非法: a.txt";
    assert_eq!(
        extract_err(&options(
            &bad_offset,
            &scratch.join("offset").to_string_lossy()
        )),
        offset_failure
    );
    assert_eq!(
        test_archive(&bad_offset, "").expect("校验").failures,
        vec![offset_failure]
    );

    // 不安全的路径 / 链接、重名：动工之前就拒绝
    let spec = AsarSpec {
        files: Vec::new(),
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: vec![("../evil.txt".to_string(), b"aaaaa".to_vec())],
    };
    let unsafe_archive = write_archive(&scratch, "unsafe.asar", &build_asar(&spec));
    let output_dir = scratch.join("unsafe");
    assert_eq!(
        extract_err(&options(&unsafe_archive, &output_dir.to_string_lossy())),
        "归档含不安全路径: ../evil.txt"
    );
    assert!(!output_dir.exists());
    // test 只核数据：路径不安全不扣分（包里的数据照核）
    let report = test_archive(&unsafe_archive, "").expect("校验");
    assert_eq!((report.tested_entries, report.failures.len()), (1, 0));
    let spec = AsarSpec {
        files: vec![asar_file("app/a.txt", b"aaaaa")],
        links: vec![("app/up".to_string(), "../../etc".to_string())],
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    };
    let unsafe_link = write_archive(&scratch, "unsafe-link.asar", &build_asar(&spec));
    assert_eq!(
        extract_err(&options(
            &unsafe_link,
            &scratch.join("link").to_string_lossy()
        )),
        "归档含不安全符号链接: app/up -> ../../etc"
    );
    let spec = AsarSpec {
        files: vec![asar_file("a.txt", b"one"), asar_file("a.txt", b"two")],
        links: Vec::new(),
        empty_dirs: Vec::new(),
        raw_files: Vec::new(),
    };
    let duplicated = write_archive(&scratch, "dup.asar", &build_asar(&spec));
    assert_eq!(
        extract_err(&options(
            &duplicated,
            &scratch.join("dup").to_string_lossy()
        )),
        "归档含重复条目名: a.txt"
    );
    std::fs::remove_dir_all(scratch).unwrap();
}
