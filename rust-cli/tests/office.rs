//! office 家族的端到端：入库的合成样本（`tests/fixtures/office/`，来历见那边的 `make.sh`）经引擎转成
//! OOXML。内置引擎（office_oxide）每个平台都跑；外部引擎里 LibreOffice 那一条按机器装没装决定跑不跑，
//! mac 上没有 Microsoft Office / WPS 的话只能走到「未检测到」那一步。引擎优先级（排前面的先用、
//! 用不上换下一个）拿「指错的 LibreOffice 路径」当确定性用不上的引擎——哪台机器上都是这个结果。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rust_core::contract::{Hooks, LogLine, Outcome};
use rust_core::office::{self, BUILTIN, ConvertResult, LIBREOFFICE, MSOFFICE, Pick, WPS};
use zip::ZipArchive;

/// 夹具目录
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/office");

/// 用完即删的临时目录
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zpack-office-{label}-{}", std::process::id()));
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

    /// 把一个夹具拷进临时目录（改名）
    fn copy_fixture(&self, fixture_name: &str, local_name: &str) -> String {
        let target = self.path(local_name);
        std::fs::copy(fixture(fixture_name), &target).expect("拷夹具");
        target
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(name: &str) -> String {
    Path::new(FIXTURES)
        .join(name)
        .to_str()
        .expect("夹具路径是 UTF-8")
        .to_string()
}

/// 读 OOXML 包里的一个条目
fn entry_text(package_path: &str, entry_name: &str) -> String {
    let mut archive = ZipArchive::new(std::fs::File::open(package_path).expect("打开产物"))
        .expect("产物是 zip 包");
    let mut entry = archive
        .by_name(entry_name)
        .unwrap_or_else(|_| panic!("产物里没有 {entry_name}"));
    let mut text = String::new();
    std::io::Read::read_to_string(&mut entry, &mut text).expect("读条目");
    text
}

/// 包里的某个条目里有这段文字吗（LibreOffice 把字符串写在哪个部件里不固定）
fn package_contains(package_path: &str, needle: &str) -> bool {
    package_entries(package_path)
        .values()
        .any(|bytes| String::from_utf8_lossy(bytes).contains(needle))
}

/// OOXML 包里的全部条目：名字 → 字节
fn package_entries(package_path: &str) -> BTreeMap<String, Vec<u8>> {
    let mut archive = ZipArchive::new(std::fs::File::open(package_path).expect("打开产物"))
        .expect("产物是 zip 包");
    let entry_names: Vec<String> = (0..archive.len())
        .map(|entry_idx| {
            archive
                .by_index(entry_idx)
                .expect("按序号取条目")
                .name()
                .expect("读条目名")
                .into_owned()
        })
        .collect();
    entry_names
        .into_iter()
        .map(|name| {
            let mut entry = archive.by_name(&name).expect("按名字取条目");
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("读条目");
            (name, bytes)
        })
        .collect()
}

/// 内置引擎转换，过程日志收进向量一起返回
fn convert(input: &str, output: &str) -> (Result<ConvertResult, String>, Vec<String>) {
    convert_with(input, output, &[BUILTIN], None)
}

/// 不点名的一个引擎
fn pick(engine: office::Engine) -> Pick {
    Pick { engine, path: None }
}

/// 按一份引擎优先级转换，过程日志收进向量一起返回。`libreoffice_path` 是 `--libreoffice-path` 的
/// 语义：列表里没自带路径的 LibreOffice 都用它
fn convert_with(
    input: &str,
    output: &str,
    engines: &[office::Engine],
    libreoffice_path: Option<&str>,
) -> (Result<ConvertResult, String>, Vec<String>) {
    let picks: Vec<Pick> = engines
        .iter()
        .map(|engine| Pick {
            engine: *engine,
            path: if *engine == LIBREOFFICE {
                libreoffice_path.map(str::to_string)
            } else {
                None
            },
        })
        .collect();
    convert_picks(input, output, &picks)
}

/// 按一份优先级列表转换（每一项可以点名一份安装）
fn convert_picks(
    input: &str,
    output: &str,
    picks: &[Pick],
) -> (Result<ConvertResult, String>, Vec<String>) {
    let lines = Mutex::new(Vec::new());
    let result = office::convert(input, output, picks, &|message| {
        lines.lock().expect("日志锁").push(message);
    });
    (result, lines.into_inner().expect("日志锁"))
}

fn file_len(path: &str) -> u64 {
    std::fs::metadata(path).expect("产物在").len()
}

/// 三个族各转各的：产物里的文字都在，结果的字段与产物对得上
#[test]
fn legacy_families_convert() {
    let scratch = ScratchDir::new("families");

    let (result, logs) = convert(&fixture("legacy.doc"), &scratch.path("a.docx"));
    let result = result.expect("doc → docx");
    assert_eq!(result.source_format, "doc");
    assert_eq!(result.target_format, "docx");
    assert_eq!(result.engine, None);
    assert_eq!(result.size_bytes, file_len(&result.output));
    assert!(
        logs.is_empty(),
        "完好的文档不该有「读得不完整」的日志：{logs:?}"
    );
    let document = entry_text(&result.output, "word/document.xml");
    assert!(document.contains("zpack office fixture"), "{document}");
    assert!(
        document.contains("Alpha Bravo 中文混排 123。"),
        "{document}"
    );

    let result = convert(&fixture("sheet.xls"), &scratch.path("s.xlsx"))
        .0
        .expect("xls → xlsx");
    assert_eq!(
        (result.source_format.as_str(), result.target_format.as_str()),
        ("xls", "xlsx")
    );
    let sheet = entry_text(&result.output, "xl/worksheets/sheet1.xml");
    for needle in [
        "<t>name</t>",
        "<t>score</t>",
        "<t>alpha</t>",
        "<v>90</v>",
        "<t>bravo</t>",
        "<v>85</v>",
    ] {
        assert!(sheet.contains(needle), "工作表里少了 {needle}：{sheet}");
    }

    let result = convert(&fixture("slides.ppt"), &scratch.path("p.pptx"))
        .0
        .expect("ppt → pptx");
    assert_eq!(
        (result.source_format.as_str(), result.target_format.as_str()),
        ("ppt", "pptx")
    );
    // 中英文换了字体，文字被拆成两段：各查各的
    let slide = entry_text(&result.output, "ppt/slides/slide1.xml");
    assert!(
        slide.contains("SlideFixture Alpha") && slide.contains("中文"),
        "{slide}"
    );
    assert!(entry_text(&result.output, "ppt/slides/slide2.xml").contains("SlideFixture Bravo 123"));
}

/// `.wps / .et / .dps` 是现代 WPS 的文件，与 MS 旧格式同构：按对应的 MS 格式读，产物与 MS 扩展名的
/// 一模一样，`source_format` 记成 `族名(别名)`
#[test]
fn wps_aliases_read_as_their_ms_twins() {
    let scratch = ScratchDir::new("aliases");
    for (source, alias, label, output_name) in [
        ("legacy.doc", "a.wps", "doc(wps)", "a.docx"),
        ("sheet.xls", "s.et", "xls(et)", "s.xlsx"),
        ("slides.ppt", "p.dps", "ppt(dps)", "p.pptx"),
    ] {
        let input = scratch.copy_fixture(source, alias);
        let twin = scratch.path(&format!("twin-{output_name}"));
        convert(&fixture(source), &twin).0.expect("MS 扩展名转得出");
        let mine = scratch.path(output_name);
        let result = convert(&input, &mine)
            .0
            .unwrap_or_else(|reason| panic!("{alias}：{reason}"));
        assert_eq!(result.source_format, label);
        assert_eq!(
            package_entries(&mine),
            package_entries(&twin),
            "{alias} 的产物该与 {source} 的相同"
        );
    }
}

/// 扩展名与内容不符的文件拒绝：Go 把 `sheet.xls` 改名成 `.doc` 报成功，转出一个装着表格的 docx。
/// 被拒绝时输出路径上原有的文件一个字节不动
#[test]
fn misnamed_container_is_refused() {
    let scratch = ScratchDir::new("misnamed");
    // （夹具，顶着的名字，目标扩展名，文案里该有的半句）
    for (source, wrong_name, target, needle) in [
        (
            "sheet.xls",
            "wrong.doc",
            "docx",
            "里装的是 Excel 工作簿，不是 Word 文档",
        ),
        (
            "legacy.doc",
            "wrong.xls",
            "xlsx",
            "里装的是 Word 文档，不是 Excel 工作簿",
        ),
        (
            "sheet.xls",
            "wrong.dps",
            "pptx",
            "里装的是 Excel 工作簿，不是 PowerPoint 演示",
        ),
        (
            "legacy.doc",
            "wrong.et",
            "xlsx",
            "里装的是 Word 文档，不是 Excel 工作簿",
        ),
    ] {
        let input = scratch.copy_fixture(source, wrong_name);
        let output = scratch.path(&format!("kept.{target}"));
        std::fs::write(&output, b"the file that was here before").expect("造原有文件");
        let (result, logs) = convert(&input, &output);
        let reason = result.expect_err("内容与扩展名不符要拒绝");
        assert!(reason.contains(needle), "{wrong_name}：{reason}");
        assert!(logs.is_empty(), "拒绝之前不该报「读得不完整」：{logs:?}");
        assert_eq!(
            std::fs::read(&output).unwrap(),
            b"the file that was here before"
        );
    }
}

/// 坏文件报错且不留半成品；读得不完好的文档照常转，日志里如实说
#[test]
fn failures_are_clean_and_damage_is_logged() {
    let scratch = ScratchDir::new("failures");

    let garbage = scratch.path("garbage.doc");
    std::fs::write(&garbage, b"garbage").unwrap();
    let output = scratch.path("x.docx");
    assert_eq!(
        convert(&garbage, &output).0,
        Err("无法读取 .doc——文件损坏或非 doc 二进制格式".to_string())
    );
    assert!(!Path::new(&output).exists(), "失败不留半成品");

    // WPS 2000 那一代的私有二进制：不是 OLE2 容器
    let private = scratch.path("old.wps");
    std::fs::write(&private, [0x00, 0x01, 0x02, b'w', b'p', b's']).unwrap();
    assert_eq!(
        convert(&private, &output).0,
        Err(
            "非现代 WPS 文件（WPS 私有二进制不支持——请用 WPS Office 另存为对应 MS 格式）"
                .to_string()
        )
    );

    assert_eq!(
        convert(&scratch.path("missing.doc"), &output).0,
        Err(format!("路径不存在: {}", scratch.path("missing.doc")))
    );

    // 截掉一截的文档还打得开：转出读到的部分，日志里说哪里不完整
    let whole = std::fs::read(fixture("legacy.doc")).unwrap();
    let truncated = scratch.path("truncated.doc");
    std::fs::write(&truncated, &whole[..whole.len() * 93 / 100]).unwrap();
    let (result, logs) = convert(&truncated, &scratch.path("t.docx"));
    result.expect("截断的文档还转得出");
    assert!(
        logs.iter()
            .any(|line| line.starts_with("文档读得不完整，转换结果可能缺内容：")),
        "{logs:?}"
    );
}

/// 命令面：用法、缺值、成功信封的字段与键序
#[test]
fn cli_face() {
    let scratch = ScratchDir::new("cli");
    let mut hooks = Hooks {
        log: Arc::new(|_: &LogLine| {}),
        read_stdin: Box::new(|| Ok(Vec::new())),
    };

    let outcome = run(&mut hooks, &["office", "convert", "a.doc"]);
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(error_info(&outcome), usage_text());

    let input = scratch.copy_fixture("legacy.doc", "a.doc");
    let output = scratch.path("a.docx");
    // `--libreoffice-path` 的值不是位置参数：这里只剩一个位置参数
    let outcome = run(
        &mut hooks,
        &[
            "office",
            "convert",
            &input,
            "--libreoffice-path",
            "/nowhere",
        ],
    );
    assert_eq!(error_info(&outcome), usage_text());

    let outcome = run(
        &mut hooks,
        &[
            "office",
            "convert",
            "--try-wps",
            "--try-libreoffice",
            &input,
            &output,
        ],
    );
    assert_eq!(
        error_info(&outcome),
        "--try-msoffice / --try-wps / --try-libreoffice 三旗标互斥（一次选一个引擎）"
    );
    assert!(!Path::new(&output).exists());

    let outcome = run(&mut hooks, &["office", "convert", &input, &output]);
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(
        String::from_utf8_lossy(&outcome.stdout),
        format!(
            "{{\"is_success\":true,\"data\":{{\"input\":\"{input}\",\"output\":\"{output}\",\"source_format\":\"doc\",\"target_format\":\"docx\",\"size_bytes\":{}}}}}\n",
            file_len(&output)
        )
    );
}

/// `office convert` 参数不对时的用法（信封里的样子：换行转义过）
fn usage_text() -> String {
    "用法: office convert <输入> <输出> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]\\n--try-* = 探测本机已装套件，隐藏后台进程转换（三旗标互斥）\\n--engine-priority = 引擎优先级，逗号分隔（builtin、msoffice、wps、libreoffice，可写「引擎=路径」点名一份安装）：排前面的先用，没装或转不动换下一个\\n--libreoffice-path = 显式指路 LibreOffice（根目录或 soffice.exe 均可；便携版/自定义安装位场景）\\noffice detect = 列出本机装了哪些引擎、各在哪、什么版本".to_string()
}

fn run(hooks: &mut Hooks, args: &[&str]) -> Outcome {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    rust_core::contract::run(&argv, hooks)
}

/// 失败信封里的 error_info（没转义过的换行按原样留着，这里只用于单行文案）
fn error_info(outcome: &Outcome) -> String {
    String::from_utf8_lossy(&outcome.stdout)
        .trim_end()
        .strip_prefix("{\"is_success\":false,\"error_info\":\"")
        .and_then(|rest| rest.strip_suffix("\"}"))
        .unwrap_or_else(|| panic!("不是失败信封: {}", String::from_utf8_lossy(&outcome.stdout)))
        .to_string()
}

/// LibreOffice 引擎：机器上装了才跑。产物是 LibreOffice 自己的 docx；源文件旁边已有的同名文件不被盖掉
/// （Go 把 soffice 的输出目录设成目标所在目录，`legacy.docx` 会被它覆盖后再被改名拿走）
#[test]
fn libreoffice_engine() {
    if !office::libreoffice_available() {
        eprintln!("没装 LibreOffice，跳过");
        return;
    }
    let scratch = ScratchDir::new("libreoffice");
    let input = scratch.copy_fixture("legacy.doc", "legacy.doc");
    let sibling = scratch.path("legacy.docx");
    std::fs::write(&sibling, b"keep me").expect("造同名文件");
    let output = scratch.path("out.docx");
    let result = convert_with(&input, &output, &[LIBREOFFICE], None)
        .0
        .expect("LibreOffice 转得出");
    assert_eq!(result.engine, Some("libreoffice"));
    assert_eq!(result.source_format, "doc");
    assert!(entry_text(&output, "word/document.xml").contains("Alpha Bravo"));
    assert_eq!(
        std::fs::read(&sibling).unwrap(),
        b"keep me",
        "源文件旁边的同名文件不该被盖掉"
    );
    assert!(
        !std::fs::read_dir(&scratch.0).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".zpack-lo-")),
        "私有的临时目录用完要清"
    );

    // 表格与演示也走一遍：LibreOffice 自己的产物，文字都在
    let sheet = scratch.copy_fixture("sheet.xls", "sheet.xls");
    let xlsx = scratch.path("sheet.xlsx");
    convert_with(&sheet, &xlsx, &[LIBREOFFICE], None)
        .0
        .expect("xls → xlsx");
    assert!(package_contains(&xlsx, "alpha") && package_contains(&xlsx, "bravo"));
    let show = scratch.copy_fixture("slides.ppt", "slides.ppt");
    let pptx = scratch.path("slides.pptx");
    convert_with(&show, &pptx, &[LIBREOFFICE], None)
        .0
        .expect("ppt → pptx");
    let slide = entry_text(&pptx, "ppt/slides/slide1.xml");
    assert!(slide.contains("SlideFixture Alpha"), "{slide}");

    // 指路：目录与可执行文件都认；指的位置没有 soffice 就报错，不回退到自动探测
    let detected = office::libreoffice::resolve_command(None).expect("探测得到");
    assert!(office::libreoffice::resolve_command(Some(&detected[0])).is_ok());
    assert_eq!(
        convert_with(
            &input,
            &output,
            &[LIBREOFFICE],
            Some(&scratch.path("nowhere"))
        )
        .0,
        Err(format!(
            "指定的 LibreOffice 路径下找不到 soffice：{}（根目录或 soffice 可执行文件都可以）",
            scratch.path("nowhere")
        ))
    );
    let stale = std::fs::read(&output).unwrap();
    let private = scratch.path("old.wps");
    std::fs::write(&private, [0x00, 0x01, 0x02, b'w', b'p', b's']).unwrap();
    assert!(
        convert_with(&private, &output, &[LIBREOFFICE], None)
            .0
            .unwrap_err()
            .starts_with("非现代 WPS 文件")
    );
    assert_eq!(std::fs::read(&output).unwrap(), stale, "失败不动已有的产物");

    let garbage = scratch.path("garbage.doc");
    std::fs::write(&garbage, b"garbage").unwrap();
    assert_eq!(
        convert_with(&garbage, &scratch.path("g.docx"), &[LIBREOFFICE], None).0,
        Err("无法读取 .doc——文件损坏或非 doc 二进制格式".to_string())
    );

    // 优先级：内置排在前面就不起 soffice（产物是 office_oxide 的）；LibreOffice 排在前面就用它的
    let builtin_first = scratch.path("builtin-first.docx");
    let result = convert_with(&input, &builtin_first, &[BUILTIN, LIBREOFFICE], None)
        .0
        .expect("内置引擎转得出");
    assert_eq!(result.engine, None);
    assert!(
        !package_contains(&builtin_first, "LibreOffice"),
        "内置排在前面：产物不该是 LibreOffice 的"
    );
    let libreoffice_first = scratch.path("libreoffice-first.docx");
    let result = convert_with(&input, &libreoffice_first, &[LIBREOFFICE, BUILTIN], None)
        .0
        .expect("LibreOffice 排在前面就用它");
    assert_eq!(result.engine, Some("libreoffice"));
    assert!(package_contains(&libreoffice_first, "LibreOffice"));
}

/// mac 上的 Microsoft Office 与 WPS：装没装都有明确的说法，不起外部进程、不产出文件。
/// 机器上真装了 Word 的话这条跳过（自动化的那一步要人盯着）
#[test]
fn mac_suites_say_what_they_can_do() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let scratch = ScratchDir::new("suites");
    let input = scratch.copy_fixture("legacy.doc", "legacy.doc");
    let output = scratch.path("x.docx");

    let reason = convert_with(&input, &output, &[WPS], None)
        .0
        .expect_err("mac 上的 WPS 没有自动化接口");
    let wps_reason = reason;
    assert!(
        wps_reason.starts_with("检测到 WPS（macOS）") || wps_reason == "未检测到 WPS（macOS）",
        "{wps_reason}"
    );
    assert!(!Path::new(&output).exists());

    if office::mac_word_present() {
        eprintln!("装了 Word，跳过");
        return;
    }
    assert_eq!(
        convert_with(&input, &output, &[MSOFFICE], None).0,
        Err(
            "未检测到 Microsoft Word——安装后重试，或设置 ZPACK_OFFICE_WORD_PATH 显式指定"
                .to_string()
        )
    );
    let workbook = scratch.copy_fixture("sheet.xls", "sheet.xls");
    assert_eq!(
        convert_with(&workbook, &scratch.path("y.xlsx"), &[MSOFFICE], None).0,
        Err(
            "未检测到 Microsoft Excel——安装后重试，或设置 ZPACK_OFFICE_WORD_PATH 显式指定"
                .to_string()
        )
    );

    // 优先级：两家都用不上，换内置引擎转出来，日志挨个说
    let fallen_back = scratch.path("z.docx");
    let (result, logs) = convert_with(&input, &fallen_back, &[WPS, MSOFFICE, BUILTIN], None);
    assert_eq!(result.expect("内置引擎转得出").engine, None);
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert!(logs[0].starts_with("跳过 WPS（"), "{}", logs[0]);
    assert!(
        logs[1].starts_with("跳过 Microsoft Office（"),
        "{}",
        logs[1]
    );
    assert!(
        logs.iter()
            .all(|line| line.ends_with("），按优先级换下一个"))
    );

    // 只有两家、都转不成：挨个说原因
    let (result, logs) = convert_with(&input, &fallen_back, &[MSOFFICE, WPS], None);
    assert_eq!(
        result,
        Err(format!(
            "按优先级试过 2 个引擎都没转成：Microsoft Office：未检测到 Microsoft Word——安装后重试，或设置 ZPACK_OFFICE_WORD_PATH 显式指定；WPS：{}",
            wps_reason
        ))
    );
    assert_eq!(logs.len(), 1, "{logs:?}");
}

/// 引擎优先级：排前面的先用；用不上（没装、这个平台用不了、转不动）记一条日志换下一个；点名一个
/// 引擎时报它自己的原因；全都没转成挨个说。拿「指错的 LibreOffice 路径」当确定性用不上的引擎——
/// 哪台机器上都是这个结果（指了路就不回退到自动探测）
#[test]
fn engine_priority_falls_through_to_the_next() {
    let scratch = ScratchDir::new("priority");
    let input = scratch.copy_fixture("legacy.doc", "legacy.doc");
    let output = scratch.path("out.docx");
    let nowhere = scratch.path("nowhere");
    let wrong_path = format!(
        "指定的 LibreOffice 路径下找不到 soffice：{nowhere}（根目录或 soffice 可执行文件都可以）"
    );

    // LibreOffice 排在前面但指错了路：换内置引擎
    let (result, logs) = convert_with(&input, &output, &[LIBREOFFICE, BUILTIN], Some(&nowhere));
    let result = result.expect("内置引擎转得出");
    assert_eq!(result.engine, None);
    assert_eq!(
        logs,
        vec![format!(
            "跳过 LibreOffice（{wrong_path}），按优先级换下一个"
        )]
    );
    assert!(entry_text(&result.output, "word/document.xml").contains("zpack office fixture"));

    // 只点名 LibreOffice：它的原因原样报，不留产物、没有日志
    std::fs::remove_file(&output).unwrap();
    let (result, logs) = convert_with(&input, &output, &[LIBREOFFICE], Some(&nowhere));
    assert_eq!(result, Err(wrong_path.clone()));
    assert!(logs.is_empty(), "{logs:?}");
    assert!(!Path::new(&output).exists());

    // 全都没转成：挨个说原因。只有 OLE2 魔数的文件过得了门槛，内置引擎打不开
    let hollow = scratch.path("hollow.doc");
    std::fs::write(&hollow, [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]).unwrap();
    let (result, logs) = convert_with(&hollow, &output, &[LIBREOFFICE, BUILTIN], Some(&nowhere));
    assert_eq!(
        result,
        Err(format!(
            "按优先级试过 2 个引擎都没转成：LibreOffice：{wrong_path}；内置引擎：无法读取 .doc——文件损坏或非 doc 二进制格式"
        ))
    );
    assert_eq!(logs.len(), 1, "最后一个不用再记「换下一个」：{logs:?}");
    assert!(!Path::new(&output).exists());
}

/// 命令面的优先级：大小写与空白都认、重复的只留一个；成功信封照旧（内置引擎不带 engine 字段）
#[test]
fn cli_engine_priority_face() {
    let scratch = ScratchDir::new("cli-priority");
    let mut hooks = Hooks {
        log: Arc::new(|_: &LogLine| {}),
        read_stdin: Box::new(|| Ok(Vec::new())),
    };
    let input = scratch.copy_fixture("legacy.doc", "legacy.doc");
    let output = scratch.path("a.docx");
    let outcome = run(
        &mut hooks,
        &[
            "office",
            "convert",
            &input,
            &output,
            "--engine-priority",
            " LibreOffice ,, BUILTIN , libreoffice",
            "--libreoffice-path",
            "/nowhere",
        ],
    );
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(
        String::from_utf8_lossy(&outcome.stdout),
        format!(
            "{{\"is_success\":true,\"data\":{{\"input\":\"{input}\",\"output\":\"{output}\",\"source_format\":\"doc\",\"target_format\":\"docx\",\"size_bytes\":{}}}}}\n",
            file_len(&output)
        )
    );
}

/// `office detect`：四个引擎按固定顺序各一行；装了的带路径与版本号，没装的给原因；未知旗标照旧静默忽略。
/// 这台机器上装没装什么由用例自己看探测结果，不断言具体装了哪个
#[test]
fn detect_lists_what_this_machine_has() {
    let mut hooks = Hooks {
        log: Arc::new(|_: &LogLine| {}),
        read_stdin: Box::new(|| Ok(Vec::new())),
    };
    let outcome = run(&mut hooks, &["office", "detect", "--foo", "bar"]);
    assert_eq!(outcome.exit_code, 0);
    let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("detect 出的是 JSON");
    let engines = parsed["data"]["engines"]
        .as_array()
        .expect("engines 是数组");
    let names: Vec<&str> = engines
        .iter()
        .map(|row| row["engine"].as_str().expect("engine 是字符串"))
        .collect();
    assert_eq!(names, ["builtin", "msoffice", "wps", "libreoffice"]);
    for row in engines {
        let installs = row["installs"].as_array().expect("installs 是数组");
        let usable = installs
            .iter()
            .filter(|install| install["usable"] == true)
            .count();
        // 一份能用的都没有就必须说原因（装了一部分应用时，缺的那些也在原因里）
        if usable == 0 {
            assert!(
                row["note"].as_str().is_some_and(|note| !note.is_empty()),
                "{row}"
            );
        }
        for install in installs {
            assert!(install["label"].is_string(), "{install}");
            assert!(install["usable"].is_boolean(), "{install}");
            // 用不了的写明原因；能用、有落点的带路径
            if install["usable"] != true {
                assert!(
                    install["note"]
                        .as_str()
                        .is_some_and(|note| !note.is_empty()),
                    "{install}"
                );
            }
            if install.get("family").is_some() {
                assert!(
                    ["doc", "xls", "ppt"].contains(&install["family"].as_str().expect("family")),
                    "{install}"
                );
            }
        }
    }
    // 内置引擎恒有一份能用的，带库的版本号
    let builtin = &engines[0]["installs"][0];
    assert_eq!(builtin["label"], "内置引擎");
    assert!(
        builtin["version"]
            .as_str()
            .is_some_and(|version| version.contains('.')),
        "内置引擎带库的版本号：{builtin}"
    );
    assert_eq!(builtin["usable"], true);
    assert!(builtin.get("path").is_none(), "内置引擎没有落点");

    // 探测结果与引擎层对得上
    let detected = office::detect_all();
    for (engine, found) in &detected {
        let row = engines
            .iter()
            .find(|row| row["engine"] == engine.name)
            .expect("每个引擎一行");
        assert_eq!(
            row["installs"].as_array().expect("数组").len(),
            found.installs.len()
        );
        for (install, json) in found
            .installs
            .iter()
            .zip(row["installs"].as_array().expect("数组"))
        {
            assert_eq!(json["label"], install.label);
            assert_eq!(json["usable"], install.usable);
            assert_eq!(json.get("version").is_some(), !install.version.is_empty());
            assert_eq!(json.get("path").is_some(), !install.path.is_empty());
        }
    }
}

/// 点名一份安装：`引擎=路径` 与 `--libreoffice-path` 一个意思，只认那一份（不回退到探测）；指错了
/// 就是那一份用不了。拿探测到的真路径点名，用的就是它
#[test]
fn a_pointed_install_is_honoured() {
    let scratch = ScratchDir::new("pointed");
    let input = scratch.copy_fixture("legacy.doc", "legacy.doc");
    let nowhere = scratch.path("nowhere");
    let wrong_path = format!(
        "指定的 LibreOffice 路径下找不到 soffice：{nowhere}（根目录或 soffice 可执行文件都可以）"
    );

    // 点名的路径错了：这一项用不上，换下一个；原因与 --libreoffice-path 指错时一字不差
    let (result, logs) = convert_picks(
        &input,
        &scratch.path("a.docx"),
        &[
            Pick {
                engine: LIBREOFFICE,
                path: Some(nowhere.clone()),
            },
            pick(BUILTIN),
        ],
    );
    assert_eq!(result.expect("内置引擎转得出").engine, None);
    assert_eq!(
        logs,
        vec![format!(
            "跳过 LibreOffice（{wrong_path}），按优先级换下一个"
        )]
    );

    let detected = office::libreoffice::resolve_command(None);
    let Ok(command) = detected else {
        eprintln!("没装 LibreOffice，跳过后半段");
        return;
    };
    // 探测到的每一份都能拿来点名：点名哪份就用哪份
    let (result, logs) = convert_picks(
        &input,
        &scratch.path("b.docx"),
        &[Pick {
            engine: LIBREOFFICE,
            path: Some(command[0].clone()),
        }],
    );
    assert_eq!(
        result.expect("点名的那份转得出").engine,
        Some("libreoffice")
    );
    assert!(logs.is_empty(), "{logs:?}");
}
