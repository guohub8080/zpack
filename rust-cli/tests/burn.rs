//! 刻录的端到端：做出来的光盘镜像拿自家读取层读回核对（`list` / `test` / `extract`）。
//!
//! 这台机器上没有光驱——「真的刻进去」没有硬件可验。这里验到镜像为止：镜像的内容、名字、链接、
//! 多输入的摆法；`burn` 的流程（先看刻录机 → 做镜像 → 交给引擎 → 用完即删）在 rust-core 的单测里
//! 用假引擎走通。单测不碰硬件——插着光驱的机器上真跑 `burn` 会真的刻。

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rust_core::burn::{DiscFormat, DiscImage, Log, master_image};
use rust_core::contract::{Hooks, LogLine, Outcome};

/// 临时镜像里超过它就得做 ISO + UDF 桥的文件大小（ISO9660 的数据长度字段是 32 位）
const SINGLE_EXTENT_LIMIT: u64 = u32::MAX as u64;

/// 挂了忽略标记的桥接用例里，大文件超出 4 GiB 的那一段
const BRIDGE_OVERSHOOT_BYTES: u64 = 64 * 1024 * 1024;

/// ISO9660 主卷描述符所在的扇区（第 16 扇区）
const PVD_SECTOR: usize = 16;

/// 扇区的字节数
const SECTOR_BYTES: usize = 2048;

/// UDF 1.50 的卷识别串（NSR02）
const UDF_NSR02: &[u8] = b"NSR02";

/// 目录树里的一项
#[derive(Clone, Debug, PartialEq, Eq)]
enum TreeItem {
    Dir,
    File(String),
    Link(String),
}

/// 一棵目录树的全貌：相对路径 → 内容（目录、文件、指向谁的链接）
type Tree = BTreeMap<String, TreeItem>;

/// 用完即删的临时目录
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zpack-burn-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    /// 临时目录里的一个路径
    fn path(&self, name: &str) -> String {
        self.0
            .join(name)
            .to_str()
            .expect("临时目录路径是 UTF-8")
            .to_string()
    }

    /// 临时镜像的落点（每次一个新的空目录）
    fn image_dir(&self) -> String {
        let dir = self.0.join("temp");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir.to_str().expect("路径是 UTF-8").to_string()
    }

    /// 收过程日志的 Hooks
    fn hooks(&self) -> Hooks {
        Hooks {
            log: Arc::new(|_: &LogLine| {}),
            read_stdin: Box::new(|| Ok(Vec::new())),
        }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 收日志做镜像：返回（镜像，过程日志）
fn master_logged(inputs: &[String], volume_id: &str, temp_dir: &str) -> (DiscImage, Vec<String>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    let log: Log = Arc::new(move |line: &LogLine| {
        sink.lock().expect("日志锁").push(line.message.clone());
    });
    let image = master_image(inputs, volume_id, temp_dir, &log).expect("做镜像");
    (image, lines.lock().expect("日志锁").clone())
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn run(hooks: &mut Hooks, items: &[&str]) -> Outcome {
    rust_core::contract::run(&args(items), hooks)
}

/// stdout 的 JSON 文本（去掉尾换行）
fn stdout_json(outcome: &Outcome) -> String {
    String::from_utf8_lossy(&outcome.stdout)
        .trim_end()
        .to_string()
}

/// 成功信封的 data 载荷
fn data_of(outcome: &Outcome) -> serde_json::Value {
    assert_eq!(outcome.exit_code, 0, "{}", stdout_json(outcome));
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout_json(outcome)).expect("输出是 JSON");
    assert_eq!(parsed["is_success"], true, "{parsed}");
    parsed["data"].clone()
}

fn image_text(image: &DiscImage) -> String {
    image.path().to_str().expect("路径是 UTF-8").to_string()
}

/// 一棵目录树的全貌
fn tree_snapshot(root: &Path) -> Tree {
    let mut snapshot = Tree::new();
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        let mut children: Vec<PathBuf> = std::fs::read_dir(&directory)
            .expect("读目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            let name = child
                .file_name()
                .expect("有文件名")
                .to_string_lossy()
                .into_owned();
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let metadata = std::fs::symlink_metadata(&child).expect("看文件");
            if metadata.file_type().is_symlink() {
                let target = std::fs::read_link(&child).expect("读链接目标");
                snapshot.insert(
                    relative,
                    TreeItem::Link(target.to_string_lossy().into_owned()),
                );
            } else if metadata.is_dir() {
                snapshot.insert(relative.clone(), TreeItem::Dir);
                pending.push((child, relative));
            } else {
                snapshot.insert(relative, TreeItem::File(read_text(&child)));
            }
        }
    }
    snapshot
}

/// 文件内容按有损文本读（比对用）
fn read_text(path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(path).expect("读文件")).into_owned()
}

/// `list` 出来的条目名（排序后）：文件是自己的名字，目录带尾斜杠
fn listed_names(hooks: &mut Hooks, image: &DiscImage) -> Vec<String> {
    let data = data_of(&run(hooks, &["list", &image_text(image)]));
    let mut names: Vec<String> = data["entries"]
        .as_array()
        .expect("entries 是数组")
        .iter()
        .map(|entry| entry["name"].as_str().expect("name 是字符串").to_string())
        .collect();
    names.sort();
    names
}

/// 造好的镜像读回是对的：list 的条目、test 全过、extract 解出来与预期的那棵树一致（链接还是链接）。
/// iso 的条目名是镜像里的全路径，目录带尾斜杠
fn assert_image_reads_back(scratch: &ScratchDir, image: &DiscImage, expected: &Tree) {
    let mut hooks = scratch.hooks();

    let mut expected_names: Vec<String> = expected
        .iter()
        .map(|(path, item)| match item {
            TreeItem::Dir => format!("{path}/"),
            _ => path.clone(),
        })
        .collect();
    expected_names.sort();
    assert_eq!(listed_names(&mut hooks, image), expected_names);

    let data = data_of(&run(&mut hooks, &["test", &image_text(image)]));
    assert_eq!(data["all_ok"], true, "{data}");

    let output = scratch.path("extracted");
    let _ = std::fs::remove_dir_all(&output);
    data_of(&run(
        &mut hooks,
        &["extract", &image_text(image), "--output", &output],
    ));
    assert_eq!(&tree_snapshot(Path::new(&output)), expected);
}

/// 一个各家都难缠的目录：中文名、带空格的名字、110 个字符的长名、表情、隐藏文件、十层深的目录、
/// 符号链接、硬链接；`numbered_files` 是另加的成串编号文件（0 = 不加）
fn tricky_tree(root: &Path, numbered_files: usize) {
    let deep = (0..10).fold(root.to_path_buf(), |directory, depth| {
        directory.join(format!("第{depth}层"))
    });
    std::fs::create_dir_all(&deep).expect("建深层目录");
    std::fs::write(deep.join("最底下.txt"), "bottom").expect("写文件");
    std::fs::write(root.join("说明.txt"), "第一行\n第二行\n").expect("写文件");
    std::fs::create_dir_all(root.join("a b")).expect("建目录");
    std::fs::write(root.join("a b/with space.txt"), "spaced").expect("写文件");
    std::fs::write(root.join(".hidden"), "dot").expect("写文件");
    std::fs::write(root.join("🎉 party.txt"), "emoji").expect("写文件");
    std::fs::write(root.join(format!("{}.txt", "L".repeat(106))), "long").expect("写文件");
    for number in 0..numbered_files {
        std::fs::write(
            root.join(format!("file-{number:03}.txt")),
            format!("n{number}"),
        )
        .expect("写文件");
    }
    std::fs::hard_link(root.join("说明.txt"), root.join("twin.txt")).expect("硬链接");
    #[cfg(unix)]
    std::os::unix::fs::symlink("说明.txt", root.join("link.txt")).expect("符号链接");
}

/// 一个目录做成镜像：读回的名字、内容、链接与原目录一致；卷标写在主卷描述符里；用完即删
#[test]
fn a_directory_becomes_a_disc_that_reads_back() {
    let scratch = ScratchDir::new("directory");
    let source_text = scratch.path("照片 2026");
    let source = Path::new(&source_text);
    tricky_tree(source, 40);
    let expected = tree_snapshot(source);
    assert!(expected.len() > 50, "{}", expected.len());

    let temp_dir = scratch.image_dir();
    let (image, logs) = master_logged(&[source_text], "HOLIDAY", &temp_dir);
    assert_eq!(image.format(), DiscFormat::Iso);
    assert!(
        image_text(&image).starts_with(&temp_dir),
        "{}",
        image_text(&image)
    );
    // hadris 调整过的名字逐条说一声：十层深的目录在 ISO9660 里挪了位（Rock Ridge 看不出差别），
    // 长名与带表情的名字 Joliet 那一层存不下。读回来都是原名——原名在 Rock Ridge 里
    assert_eq!(logs.len(), 3, "{logs:#?}");
    assert!(logs[0].starts_with("目录超过 8 层"), "{}", logs[0]);
    assert!(logs[1].contains("LLLL"), "{}", logs[1]);
    assert!(logs[2].contains("🎉 party.txt"), "{}", logs[2]);
    assert_image_reads_back(&scratch, &image, &expected);

    let bytes = std::fs::read(image.path()).expect("读镜像");
    assert_eq!(&bytes[0x8001..0x8006], b"CD001");
    let volume_field = PVD_SECTOR * SECTOR_BYTES + 40;
    let volume_id = String::from_utf8_lossy(&bytes[volume_field..volume_field + 32])
        .trim_end()
        .to_string();
    assert_eq!(volume_id, "HOLIDAY");

    let path = image.path().to_path_buf();
    drop(image);
    assert!(!path.exists(), "用完即删");
}

/// 多个输入并排放在盘的根下（各按自己的名字）；单个文件也能刻：盘的根下就是它
#[test]
fn multiple_inputs_and_a_single_file() {
    let scratch = ScratchDir::new("multi");
    std::fs::create_dir_all(scratch.path("one/sub")).expect("建目录");
    std::fs::write(scratch.path("one/sub/inner.txt"), "inner").expect("写文件");
    std::fs::write(scratch.path("loose.txt"), "loose").expect("写文件");
    std::fs::create_dir_all(scratch.path("two")).expect("建目录");
    std::fs::write(scratch.path("two/second.txt"), "second").expect("写文件");

    let log: Log = Arc::new(|_: &LogLine| {});
    let image = master_image(
        &args(&[
            &scratch.path("one"),
            &scratch.path("loose.txt"),
            &scratch.path("two"),
        ]),
        "MULTI",
        &scratch.image_dir(),
        &log,
    )
    .expect("做镜像");
    let expected: Tree = [
        ("loose.txt", TreeItem::File("loose".to_string())),
        ("one", TreeItem::Dir),
        ("one/sub", TreeItem::Dir),
        ("one/sub/inner.txt", TreeItem::File("inner".to_string())),
        ("two", TreeItem::Dir),
        ("two/second.txt", TreeItem::File("second".to_string())),
    ]
    .into_iter()
    .map(|(path, item)| (path.to_string(), item))
    .collect();
    assert_image_reads_back(&scratch, &image, &expected);

    let image = master_image(
        &[scratch.path("loose.txt")],
        "SINGLE",
        &scratch.image_dir(),
        &log,
    )
    .expect("做镜像");
    let expected: Tree = [("loose.txt".to_string(), TreeItem::File("loose".to_string()))]
        .into_iter()
        .collect();
    assert_image_reads_back(&scratch, &image, &expected);
}

/// 这台机器上的刻录机枚举：信封的形状（有几台不比——插没插光驱每台机器不一样）
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn devices_envelope_has_its_shape() {
    let scratch = ScratchDir::new("devices");
    let mut hooks = scratch.hooks();
    let data = data_of(&run(&mut hooks, &["burn", "devices"]));
    let devices = data["devices"].as_array().expect("devices 是数组");
    for device in devices {
        assert!(device["index"].is_u64(), "{device}");
        for key in ["path", "vendor", "product", "media", "status"] {
            assert!(
                device.get(key).is_none_or(serde_json::Value::is_string),
                "{device}"
            );
        }
    }
}

/// 命令面的失败路径（都不碰刻录机）：用法、输入不存在、镜像混排、优盘模式、旗标取值
#[test]
fn command_errors_come_before_the_burner() {
    let scratch = ScratchDir::new("errors");
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    let mut hooks = Hooks {
        log: Arc::new(move |line: &LogLine| {
            sink.lock().expect("日志锁").push(line.message.clone());
        }),
        read_stdin: Box::new(|| Ok(Vec::new())),
    };
    let outcome = run(&mut hooks, &["burn"]);
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        stdout_json(&outcome),
        "{\"is_success\":false,\"error_info\":\"用法: zpack burn devices | zpack burn <镜像.iso|目录|文件...> [旗标]\"}"
    );

    let outcome = run(&mut hooks, &["burn", "/nonexistent-zpack-probe/x.iso"]);
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        stdout_json(&outcome),
        "{\"is_success\":false,\"error_info\":\"输入不存在: /nonexistent-zpack-probe/x.iso\"}"
    );

    std::fs::write(scratch.path("a.iso"), "CD001").expect("写文件");
    std::fs::write(scratch.path("b.txt"), "b").expect("写文件");
    let outcome = run(
        &mut hooks,
        &["burn", &scratch.path("a.iso"), &scratch.path("b.txt")],
    );
    assert_eq!(outcome.exit_code, 1);
    assert!(
        stdout_json(&outcome).contains("只能单独刻录"),
        "{}",
        stdout_json(&outcome)
    );

    let outcome = run(
        &mut hooks,
        &["burn", &scratch.path("a.iso"), "--mode", "live"],
    );
    assert_eq!(outcome.exit_code, 1);
    assert!(
        stdout_json(&outcome).contains("暂不支持 --mode live"),
        "{}",
        stdout_json(&outcome)
    );

    for (flag_args, needle) in [
        (vec!["--device", "x"], "--device 需要 0 起的设备序号"),
        (vec!["--speed", "0"], "--speed 需要正整数"),
        (vec!["--mode", "foo"], "--mode 取值 multi / mastered / live"),
    ] {
        let mut call = args(&["burn", &scratch.path("a.iso")]);
        call.extend(flag_args.iter().map(|arg| arg.to_string()));
        let outcome = rust_core::contract::run(&call, &mut hooks);
        assert_eq!(outcome.exit_code, 1);
        assert!(
            stdout_json(&outcome).contains(needle),
            "{}",
            stdout_json(&outcome)
        );
    }
    assert!(
        lines
            .lock()
            .expect("日志锁")
            .iter()
            .all(|line| !line.contains("镜像")),
        "还没做镜像"
    );
}

/// 超过 4 GiB 的文件：镜像改做 ISO + UDF 桥。手动跑（`cargo test -p zpack --test burn -- --ignored`）——
/// 要写 4 GiB 多的数据，占盘也慢，不进常规测试。mac 内核挂载后读回逐字节一致是 2026-12-10 实测的
/// （证据见 AGENTS.md「Rust 换栈」P4 第六件）；这里只验到「确实是桥」
#[test]
#[ignore = "要写 4 GiB 多的数据：改了桥接逻辑再手动跑"]
fn a_file_over_4gib_makes_an_iso_udf_bridge() {
    let scratch = ScratchDir::new("bridge");
    let big = scratch.path("big.bin");
    let file = std::fs::File::create(&big).expect("建文件");
    file.set_len(SINGLE_EXTENT_LIMIT + BRIDGE_OVERSHOOT_BYTES)
        .expect("撑大");
    drop(file);
    let (image, logs) = master_logged(&[big], "BIG", &scratch.image_dir());
    eprintln!("bridge: {} bytes, logs {logs:?}", image.size_bytes());
    assert_eq!(image.format(), DiscFormat::IsoUdfBridge);
    assert!(image.size_bytes() > SINGLE_EXTENT_LIMIT);
    // UDF 的卷识别序列（NSR02 = UDF 1.50）在镜像开头
    let mut head = vec![0u8; 64 * 1024];
    std::fs::File::open(image.path())
        .expect("打开镜像")
        .read_exact(&mut head)
        .expect("读开头");
    assert!(
        head.windows(UDF_NSR02.len())
            .any(|window| window == UDF_NSR02)
    );
}

/// 入库夹具 `core/testdata/iso/rr-nm.iso` 的生成器（手动跑：
/// `cargo test -p zpack --test burn write_rr_nm_fixture -- --ignored`）：zpack 自己做镜像（hadris）的
/// 典型样子——Rock Ridge 带 NM 原名、Joliet 那一层存不下的名字被改写（表情符号、超过 64 个字符）、
/// 只在主树里的符号链接、十层深的目录、硬链接。差分用例拿它记录 Rust 与 Go 的读取差异；
/// bsdtar 与 mac 内核挂载的口径和 Rust 一致（2026-12-10 实测）
#[test]
#[ignore = "只在要重新生成夹具时手动跑"]
fn write_rr_nm_fixture() {
    let root = std::env::temp_dir().join(format!("zpack-rr-nm-fixture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    tricky_tree(&root, 0);
    let scratch = ScratchDir::new("fixture");
    let (image, _logs) = master_logged(
        &[root.to_string_lossy().into_owned()],
        "RRNM",
        &scratch.image_dir(),
    );
    let target =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust-core/tests/fixtures/iso/rr-nm.iso");
    std::fs::copy(image.path(), &target).expect("写夹具");
    eprintln!("wrote {} ({} bytes)", target.display(), image.size_bytes());
    let _ = std::fs::remove_dir_all(&root);
}
