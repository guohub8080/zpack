//! Microsoft Office 与 WPS 两个外部引擎：让本机已装的套件在后台把文档另存为 OOXML。
//!
//! 每个引擎是一对函数（探测 [`detect_msoffice`] / [`detect_wps`]、转换 [`convert_msoffice`] /
//! [`convert_wps`]，签名同 [`super::DetectFn`] / [`super::ConvertFn`]），流程各写一份；两个套件之间、
//! 三个平台之间的差异全在 [`Suite`] 那张表里——每一项（找安装、取版本、没装时怎么说、这个平台能不能
//! 自动化、怎么自动化）按平台在编译期选定，三个平台的实现都参与编译检查。
//!
//! 探测按应用分：Word 管 doc、Excel 管 xls、PowerPoint 管 ppt（WPS 同理），一份安装 = 一个应用——
//! 用户可能只装了其中一两个。
//!
//! - mac：Microsoft Office 走 AppleScript（按包 ID 寻址，与安装位置、本地化的应用名无关）；WPS 在 mac 上
//!   没有自动化接口，探测到就明说
//! - Windows：两家都走 COM。Go 侧用 IDispatch 手写调用；这里起系统自带的 PowerShell，让 .NET 的 COM
//!   互操作去调——手写 COM 的那条路在开发机上连编译检查都做不了，脚本里的调用与 Go 在 Windows 上实测
//!   通过的那几条逐参数相同（同一个 ProgID、同样的打开 / 另存参数）
//! - Linux：没有 Microsoft Office；WPS 没有公开的自动化接口
//!
//! 两个引擎都把产物写到同目录的临时文件、成功才改名顶上去（[`StagedOutput`]）。
//! mac 的 AppleScript 与 Windows 的 PowerShell 两条路都是照各家的自动化词典 / COM 接口写的，开发机上
//! 没有这些软件，未实测（Go 的 mac 路径同样没有实测过）。

use std::path::Path;
use std::process::Command;

use super::content::check_magic;
use super::staged::StagedOutput;
use super::{Family, Found, Install, Log, Probe, Request, SUITE_TIMEOUT, process};

/// 环境变量：显式声明 Microsoft Office 装了（非空即跳过探测）
pub const WORD_PATH_ENV: &str = "ZPACK_OFFICE_WORD_PATH";

/// 环境变量：显式声明 WPS 装了（值是存在的路径即跳过其余探测）
pub const WPS_PATH_ENV: &str = "ZPACK_OFFICE_WPS_PATH";

/// WPS 在 mac 上的包 ID
const WPS_BUNDLE_ID: &str = "com.kingsoft.wpsoffice.mac";

/// WPS 在 mac 上的两个常见应用名
const MAC_WPS_APPS: [&str; 2] = [
    "/Applications/wpsoffice.app",
    "/Applications/WPS Office.app",
];

/// WPS 在 Linux 上的两个常见位置
const LINUX_WPS_BINARIES: [&str; 2] = ["/usr/bin/wps", "/opt/kingsoft/wps-office/office6/wps"];

/// Word 另存的格式码：缺省格式（现代的 Word 即 .docx）
const WD_FORMAT_DOCUMENT_DEFAULT: i32 = 16;

/// Word 另存为 PDF 的格式码（`wdFormatPDF`）
const WD_FORMAT_PDF: i32 = 17;

/// Excel 另存的格式码：Open XML 工作簿（.xlsx）
const XL_OPEN_XML_WORKBOOK: i32 = 51;

/// Excel 导出固定版式为 PDF 的类型码（`xlTypePDF`）
const XL_TYPE_PDF: i32 = 0;

/// PowerPoint 另存的格式码：Open XML 演示（.pptx）
const PP_SAVE_AS_OPEN_XML_PRESENTATION: i32 = 24;

/// PowerPoint 另存为 PDF 的格式码（`ppSaveAsPDF`）
const PP_SAVE_AS_PDF: i32 = 32;

/// PowerShell 脚本的退出码：没装（ProgID 没注册）
const COM_EXIT_NOT_INSTALLED: i32 = 3;

/// PowerShell 脚本的退出码：打开失败
const COM_EXIT_OPEN_FAILED: i32 = 4;

/// PowerShell 脚本的退出码：另存失败
const COM_EXIT_SAVE_FAILED: i32 = 5;

/// WPS 在 mac 上：装了也没法自动化
const MAC_WPS_NO_AUTOMATION: &str = "检测到 WPS（macOS）但该平台暂无自动化接口——请在 WPS 中另存，或用 --try-msoffice/--try-libreoffice";

/// WPS 在 Linux 上：装了也没法自动化
const LINUX_WPS_NO_AUTOMATION: &str =
    "检测到 WPS（Linux）但该平台暂无自动化接口——请在 WPS 中另存，或用 --try-libreoffice";

/// Linux 上没有 Microsoft Office
const LINUX_NO_MS_OFFICE: &str = "Linux 无 Microsoft Office——用 --try-libreoffice";

/// mac 上没检测到 WPS
const WPS_NOT_FOUND_MAC: &str = "未检测到 WPS（macOS）";

/// Linux 上没检测到 WPS
const WPS_NOT_FOUND_LINUX: &str = "未检测到 WPS（Linux）";

/// osascript 报错里的编号：等应用回应超时（缺省等 2 分钟）
const OSA_TIMEOUT: &str = "(-1712)";

/// osascript 报错里的编号：系统没有授权控制这个应用
const OSA_NOT_AUTHORIZED: &str = "(-1743)";

/// 等应用回应超时的原因
const MAC_TIMEOUT_HINT: &str = "等它响应超时——第一次用时系统会弹「授予文件访问权限」或「允许控制」的窗口，要有人在屏幕上点一下；也可能是它正弹着别的对话框";

/// 没有自动化授权的原因
const MAC_NOT_AUTHORIZED_HINT: &str =
    "系统没有授权控制它——到 系统设置 › 隐私与安全性 › 自动化 里给 zpack 打开";

/// Microsoft Office 引擎的探测：这一族文档归 Word / Excel / PowerPoint 管，各看各的装没装
pub(super) fn detect_msoffice(probe: &Probe<'_>) -> Found {
    detect_suite(&MSOFFICE_SUITE, probe)
}

/// WPS 引擎的探测：KWPS / KET / KWPP 各看各的装没装
pub(super) fn detect_wps(probe: &Probe<'_>) -> Found {
    detect_suite(&WPS_SUITE, probe)
}

/// Microsoft Office 引擎：让管这一族的应用在后台另存为 OOXML
pub(super) fn convert_msoffice(
    install: &Install,
    input: &str,
    output: &str,
    request: &Request,
    _log: Log<'_>,
) -> Result<(), String> {
    convert_suite(&MSOFFICE_SUITE, install, input, output, request)
}

/// WPS 引擎：同上
pub(super) fn convert_wps(
    install: &Install,
    input: &str,
    output: &str,
    request: &Request,
    _log: Log<'_>,
) -> Result<(), String> {
    convert_suite(&WPS_SUITE, install, input, output, request)
}

/// 一个套件引擎的差异表：每一项在三个平台里按编译期常量选定一个（`cfg!` 展开成布尔字面量，
/// 三个平台的实现都参与编译检查）
struct Suite {
    /// 这一族文档归哪个应用管
    app: fn(Family) -> App,
    /// 找这个应用在本机上的安装（给了路径就只认那个位置）；None = 没装
    find: fn(&App, Option<&str>) -> Option<Install>,
    /// 版本号（探不到留空）
    version: fn(&Install) -> String,
    /// 没装时怎么说；第二个参数是显式指的路
    absent: fn(&App, Option<&str>) -> String,
    /// 这个平台上装了也没法自动化的说明（能用的平台是空）
    cannot_automate: Option<&'static str>,
    /// 自动化：让这个应用把文档打开、另存为目标（`to_pdf` 为真时导出为 PDF）
    automate: fn(&Install, Family, &str, &str, bool) -> Result<(), String>,
}

/// Microsoft Office：mac 走 AppleScript、Windows 走 COM、Linux 没有
const MSOFFICE_SUITE: Suite = Suite {
    app: msoffice_app,
    find: if cfg!(target_os = "macos") {
        mac_find_office
    } else if cfg!(windows) {
        windows_find_app
    } else {
        linux_find_nothing
    },
    version: if cfg!(target_os = "macos") {
        mac_app_version
    } else if cfg!(windows) {
        windows_app_version
    } else {
        no_version
    },
    absent: if cfg!(target_os = "macos") {
        mac_absent_office
    } else if cfg!(windows) {
        windows_absent
    } else {
        linux_absent_office
    },
    cannot_automate: if cfg!(target_os = "macos") || cfg!(windows) {
        None
    } else {
        Some(LINUX_NO_MS_OFFICE)
    },
    automate: if cfg!(target_os = "macos") {
        mac_applescript
    } else {
        windows_com
    },
};

/// WPS：只有 Windows 走 COM；mac 与 Linux 装了也没法自动化
const WPS_SUITE: Suite = Suite {
    app: wps_app,
    find: if cfg!(target_os = "macos") {
        mac_find_wps
    } else if cfg!(windows) {
        windows_find_app
    } else {
        linux_find_wps
    },
    version: if cfg!(target_os = "macos") {
        mac_app_version
    } else if cfg!(windows) {
        windows_app_version
    } else {
        no_version
    },
    absent: if cfg!(target_os = "macos") {
        mac_absent_wps
    } else if cfg!(windows) {
        windows_absent
    } else {
        linux_absent_wps
    },
    cannot_automate: if cfg!(windows) {
        None
    } else if cfg!(target_os = "macos") {
        Some(MAC_WPS_NO_AUTOMATION)
    } else {
        Some(LINUX_WPS_NO_AUTOMATION)
    },
    automate: windows_com,
};

/// 一个套件里管一族文档的那个应用
struct App {
    /// 管哪一族文档
    family: Family,
    /// 对外的叫法（报错里用）
    name: &'static str,
    /// Windows 的 COM ProgID（装在哪个盘都行——注册表自解析）
    prog_id: &'static str,
    /// mac 的包 ID
    bundle_id: &'static str,
    /// 显式声明装了的环境变量
    path_env: &'static str,
}

/// Microsoft Office 里管这一族文档的应用
fn msoffice_app(family: Family) -> App {
    match family {
        Family::Word => App {
            family,
            name: "Microsoft Word",
            prog_id: "Word.Application",
            bundle_id: "com.microsoft.Word",
            path_env: WORD_PATH_ENV,
        },
        Family::Sheet => App {
            family,
            name: "Microsoft Excel",
            prog_id: "Excel.Application",
            bundle_id: "com.microsoft.Excel",
            path_env: WORD_PATH_ENV,
        },
        Family::Show => App {
            family,
            name: "Microsoft PowerPoint",
            prog_id: "PowerPoint.Application",
            bundle_id: "com.microsoft.Powerpoint",
            path_env: WORD_PATH_ENV,
        },
    }
}

/// WPS 里管这一族文档的应用
fn wps_app(family: Family) -> App {
    match family {
        Family::Word => App {
            family,
            name: "WPS 文字",
            prog_id: "KWPS.Application",
            bundle_id: WPS_BUNDLE_ID,
            path_env: WPS_PATH_ENV,
        },
        Family::Sheet => App {
            family,
            name: "WPS 表格",
            prog_id: "KET.Application",
            bundle_id: WPS_BUNDLE_ID,
            path_env: WPS_PATH_ENV,
        },
        Family::Show => App {
            family,
            name: "WPS 演示",
            prog_id: "KWPP.Application",
            bundle_id: WPS_BUNDLE_ID,
            path_env: WPS_PATH_ENV,
        },
    }
}

/// 套件引擎的探测：一族一族地看。探到的安装排在前面的先用；装了却没法自动化的记上原因、标成用不了。
/// `probe.family` 指了一族就只看那一族（转换前），没指就三族都看（`office detect`）
fn detect_suite(suite: &Suite, probe: &Probe<'_>) -> Found {
    let mut installs: Vec<Install> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut note = |reason: String| {
        if !missing.contains(&reason) {
            missing.push(reason);
        }
    };
    for family in probe.families() {
        let app = (suite.app)(family);
        let Some(mut install) = (suite.find)(&app, probe.path) else {
            note((suite.absent)(&app, probe.path));
            continue;
        };
        if let Some(why) = suite.cannot_automate {
            install.usable = false;
            install.note = why.to_string();
            note(why.to_string());
        }
        if probe.versions {
            install.version = (suite.version)(&install);
        }
        installs.push(install);
    }
    Found {
        installs,
        missing: missing.join("；"),
    }
}

/// 套件引擎的流程：引擎把产物写到临时文件、成功才改名顶上去 → 按表里的方式让应用另存
fn convert_suite(
    suite: &Suite,
    install: &Install,
    input: &str,
    output: &str,
    request: &Request,
) -> Result<(), String> {
    check_magic(input, request)?;
    let staged = StagedOutput::new(output);
    let temp_output = staged.temp_path().to_string();
    let to_pdf = request.output_extension == ".pdf";
    (suite.automate)(install, request.family, input, &temp_output, to_pdf)?;
    if !std::fs::metadata(&temp_output).is_ok() {
        return Err(format!("{} 没有产出文件", install.label));
    }
    staged.commit()
}

/// 找到的应用落成一份安装（自动化要的 ProgID 与包 ID 一并带上）
fn suite_install(app: &App, path: String) -> Install {
    Install {
        label: app.name.to_string(),
        version: String::new(),
        path,
        family: Some(app.family),
        usable: true,
        note: String::new(),
        command: Vec::new(),
        prog_id: app.prog_id.to_string(),
        bundle_id: app.bundle_id.to_string(),
    }
}

/// 点名的那一份在不在：指了路就只认它，不回退到探测
fn found_at(app: &App, path: &str) -> Option<Install> {
    std::fs::metadata(path)
        .is_ok()
        .then(|| suite_install(app, path.to_string()))
}

/// 指了路却没找到：原因里带上那个路径
fn absent_at(app: &App, path: Option<&str>) -> Option<String> {
    path.map(|path| format!("指定的路径下找不到 {}：{path}", app.name))
}

/// 环境变量里声明的安装位置：没设或空的当没给；设了但不是存在的路径，只当声明了装了（位置留空）
fn declared_path(path_env: &str) -> Option<String> {
    let value = std::env::var(path_env)
        .ok()
        .filter(|value| !value.is_empty())?;
    if std::fs::metadata(&value).is_ok() {
        Some(value)
    } else {
        Some(String::new())
    }
}

// ── mac ──

/// mac 上找 Microsoft Office：显式指的路 → 环境变量声明 → /Applications → Spotlight 按包 ID
fn mac_find_office(app: &App, path: Option<&str>) -> Option<Install> {
    if let Some(path) = path {
        return found_at(app, path);
    }
    let located = declared_path(app.path_env)
        .or_else(|| {
            let standard = format!("/Applications/{}.app", app.name);
            std::fs::metadata(&standard).is_ok().then_some(standard)
        })
        .or_else(|| process::spotlight_app(app.bundle_id));
    located.map(|located| suite_install(app, located))
}

/// mac 上找 WPS：显式指的路 → 环境变量指路 → PATH → Spotlight → 常见位置
fn mac_find_wps(app: &App, path: Option<&str>) -> Option<Install> {
    if let Some(path) = path {
        return found_at(app, path);
    }
    let located = None
        .or_else(|| {
            std::env::var(app.path_env)
                .ok()
                .filter(|value| !value.is_empty() && std::fs::metadata(value).is_ok())
        })
        .or_else(|| process::find_on_path(&["wps"]))
        .or_else(|| process::spotlight_app(app.bundle_id))
        .or_else(|| {
            MAC_WPS_APPS
                .iter()
                .find(|candidate| std::fs::metadata(candidate).is_ok())
                .map(|candidate| (*candidate).to_string())
        });
    located.map(|located| suite_install(app, located))
}

/// mac 上找得到 Microsoft Word 吗
pub(super) fn word_present_on_mac() -> bool {
    mac_find_office(&msoffice_app(Family::Word), None).is_some()
}

/// mac 上的版本号：.app 包的 Info.plist
fn mac_app_version(install: &Install) -> String {
    process::bundle_version(Path::new(&install.path))
}

fn mac_absent_office(app: &App, path: Option<&str>) -> String {
    absent_at(app, path).unwrap_or_else(|| {
        format!(
            "未检测到 {}——安装后重试，或设置 {WORD_PATH_ENV} 显式指定",
            app.name
        )
    })
}

fn mac_absent_wps(_app: &App, path: Option<&str>) -> String {
    absent_at(_app, path).unwrap_or_else(|| WPS_NOT_FOUND_MAC.to_string())
}

/// 按包 ID 找得到这个应用就用 AppleScript 驱动它
fn mac_applescript(
    install: &Install,
    family: Family,
    input: &str,
    output: &str,
    to_pdf: bool,
) -> Result<(), String> {
    let script = applescript(&install.bundle_id, family, input, output, to_pdf);
    let run_output = process::run(
        Command::new("osascript").arg("-e").arg(script),
        &install.label,
        Some(SUITE_TIMEOUT),
    )?;
    if run_output.exit_code != 0 {
        return Err(format!(
            "{} {}（{}）",
            install.label,
            mac_failure_hint(&run_output.last_line()),
            run_output.last_line()
        ));
    }
    Ok(())
}

/// osascript 报错的原因：等超时与没授权各有一句人话，其余是「自动化失败」
fn mac_failure_hint(osascript_error: &str) -> &'static str {
    if osascript_error.contains(OSA_TIMEOUT) {
        MAC_TIMEOUT_HINT
    } else if osascript_error.contains(OSA_NOT_AUTHORIZED) {
        MAC_NOT_AUTHORIZED_HINT
    } else {
        "自动化失败——文件可能含不支持的特性"
    }
}

/// AppleScript：打开源文档、另存为目标、关掉不存；转换前没在运行的话转换后退出，不动用户正开着的实例
fn applescript(
    bundle_id: &str,
    family: Family,
    input: &str,
    output: &str,
    to_pdf: bool,
) -> String {
    let (open, save) = match (family, to_pdf) {
        (Family::Word, false) => (
            format!("set theDoc to open {}", as_alias(input)),
            format!(
                "save as theDoc file name {} file format format document default",
                as_hfs_text(output)
            ),
        ),
        (Family::Word, true) => (
            format!("set theDoc to open {}", as_alias(input)),
            format!(
                "save as theDoc file name {} file format format PDF",
                as_hfs_text(output)
            ),
        ),
        (Family::Sheet, false) => (
            format!("open {}\n\tset theDoc to active workbook", as_alias(input)),
            format!("save as theDoc filename {}", as_hfs_text(output)),
        ),
        (Family::Sheet, true) => (
            format!("open {}\n\tset theDoc to active workbook", as_alias(input)),
            format!(
                "save workbook as theDoc filename {} file format PDF file format",
                as_hfs_text(output)
            ),
        ),
        (Family::Show, false) => (
            format!(
                "open {}\n\tset theDoc to active presentation",
                as_alias(input)
            ),
            format!("save theDoc in {}", as_posix_file(output)),
        ),
        (Family::Show, true) => (
            format!(
                "open {}\n\tset theDoc to active presentation",
                as_alias(input)
            ),
            format!("save theDoc in {} as save as PDF", as_posix_file(output)),
        ),
    };
    format!(
        "tell application id {}\n\tset wasRunning to running\n\t{open}\n\t{save}\n\t\
         close theDoc saving no\n\tif not wasRunning then quit\nend tell",
        as_literal(bundle_id)
    )
}

/// AppleScript 的字符串字面量
fn as_literal(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// AppleScript 里指向一个已存在的文件（`POSIX file "…" as alias`）
fn as_alias(path: &str) -> String {
    format!("(POSIX file {} as alias)", as_literal(path))
}

/// AppleScript 里一个路径的 HFS 写法（尚不存在的输出文件用 `as text`，不能用 `as alias`）
fn as_hfs_text(path: &str) -> String {
    format!("(POSIX file {} as text)", as_literal(path))
}

/// AppleScript 的文件引用（给 PowerPoint 的 `save … in`）
fn as_posix_file(path: &str) -> String {
    format!("(POSIX file {})", as_literal(path))
}

// ── Linux ──

/// Linux 上没有 Microsoft Office
fn linux_find_nothing(_app: &App, _path: Option<&str>) -> Option<Install> {
    None
}

/// Linux 上找 WPS：显式指的路 → 环境变量指路 → PATH → 常见位置
fn linux_find_wps(app: &App, path: Option<&str>) -> Option<Install> {
    if let Some(path) = path {
        return found_at(app, path);
    }
    let located = None
        .or_else(|| {
            std::env::var(app.path_env)
                .ok()
                .filter(|value| !value.is_empty() && std::fs::metadata(value).is_ok())
        })
        .or_else(|| process::find_on_path(&["wps"]))
        .or_else(|| {
            LINUX_WPS_BINARIES
                .iter()
                .find(|candidate| std::fs::metadata(candidate).is_ok())
                .map(|candidate| (*candidate).to_string())
        });
    located.map(|located| suite_install(app, located))
}

fn linux_absent_office(_app: &App, _path: Option<&str>) -> String {
    LINUX_NO_MS_OFFICE.to_string()
}

fn linux_absent_wps(app: &App, path: Option<&str>) -> String {
    absent_at(app, path).unwrap_or_else(|| WPS_NOT_FOUND_LINUX.to_string())
}

/// 版本号探不到的平台：留空
fn no_version(_install: &Install) -> String {
    String::new()
}

// ── Windows：PowerShell 驱动 COM ──

/// Windows 上找套件应用：ProgID 注册了就算装了（装在哪个盘都行——COM 自己按 ProgID 找）。指了路就
/// 只认那个位置；注册表问不起来（没有 reg）就当装了、交给后面的 COM 去判
fn windows_find_app(app: &App, path: Option<&str>) -> Option<Install> {
    if let Some(path) = path {
        return found_at(app, path);
    }
    match process::run(
        Command::new("cmd").args([
            "/d",
            "/c",
            &format!("chcp 65001 >nul & reg query HKCR\\{}", app.prog_id),
        ]),
        "注册表（reg）",
        None,
    ) {
        Ok(run_output) if run_output.exit_code != 0 => None,
        _ => Some(suite_install(app, String::new())),
    }
}

/// Windows 上的版本号：`HKCR\<ProgID>\CurVer` 的值形如 `Word.Application.16`，取尾巴
fn windows_app_version(install: &Install) -> String {
    let Ok(run_output) = process::run(
        Command::new("cmd").args([
            "/d",
            "/c",
            &format!(
                "chcp 65001 >nul & reg query HKCR\\{}\\CurVer",
                install.prog_id
            ),
        ]),
        "注册表（reg）",
        None,
    ) else {
        return String::new();
    };
    version_from_prog_id(&run_output.stdout_text())
}

/// `reg query …\CurVer` 的输出里那个值：`Word.Application.16` → `16`；不像这个样子就当探不到
fn version_from_prog_id(reg_output: &str) -> String {
    reg_output
        .lines()
        .find_map(|line| line.split_once("REG_SZ"))
        .and_then(|(_, value)| value.trim().rsplit('.').next())
        .unwrap_or_default()
        .to_string()
}

fn windows_absent(app: &App, path: Option<&str>) -> String {
    absent_at(app, path).unwrap_or_else(|| {
        format!(
            "未检测到 {}（COM 创建 {} 失败）——安装后重试",
            app.name, app.prog_id
        )
    })
}

/// Windows 上两家套件都走 COM：同一个流程，各自的 ProgID
fn windows_com(
    install: &Install,
    family: Family,
    input: &str,
    output: &str,
    to_pdf: bool,
) -> Result<(), String> {
    let Some(powershell) = find_powershell() else {
        return Err("未检测到 PowerShell（驱动 COM 自动化要靠它）".to_string());
    };
    let script = com_script(&install.prog_id, family, input, output, to_pdf);
    let encoded = encode_command(&script);
    let run_output = process::run(
        Command::new(powershell).args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ]),
        &install.label,
        Some(SUITE_TIMEOUT),
    )?;
    match run_output.exit_code {
        0 => Ok(()),
        COM_EXIT_NOT_INSTALLED => Err(format!(
            "未检测到 {}（COM 创建 {} 失败）——安装后重试",
            install.label, install.prog_id
        )),
        COM_EXIT_OPEN_FAILED => Err(format!(
            "{} 打开文档失败：{}",
            install.label,
            run_output.last_line()
        )),
        COM_EXIT_SAVE_FAILED => Err(format!(
            "{} 另存失败：{}（文件可能含不支持的特性）",
            install.label,
            run_output.last_line()
        )),
        exit_code => Err(format!(
            "{} 自动化失败（退出码 {exit_code}）：{}",
            install.label,
            run_output.last_line()
        )),
    }
}

/// Windows 自带的 Windows PowerShell（System32 下固定有）；找不到再看 PATH
fn find_powershell() -> Option<String> {
    if let Ok(system_root) = std::env::var("SystemRoot")
        && !system_root.is_empty()
    {
        let candidate = Path::new(&system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if std::fs::metadata(&candidate).is_ok_and(|metadata| metadata.is_file()) {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    process::find_on_path(&["powershell.exe", "powershell"])
}

/// COM 自动化的 PowerShell 脚本。隐藏窗口、不弹对话框；只读打开（不动源文件）。
/// 退出码：0 = 成功，3 = 没装（ProgID 没注册），4 = 打开失败，5 = 另存失败
fn com_script(
    prog_id: &str,
    family: Family,
    input: &str,
    output: &str,
    to_pdf: bool,
) -> String {
    let (open, save, close) = match (family, to_pdf) {
        (Family::Word, false) => (
            format!(
                "$doc = $app.Documents.Open({}, $false, $true)",
                ps_literal(input)
            ),
            format!(
                "$doc.SaveAs2({}, {WD_FORMAT_DOCUMENT_DEFAULT})",
                ps_literal(output)
            ),
            "$doc.Close($false)",
        ),
        (Family::Word, true) => (
            format!(
                "$doc = $app.Documents.Open({}, $false, $true)",
                ps_literal(input)
            ),
            format!("$doc.SaveAs2({}, {WD_FORMAT_PDF})", ps_literal(output)),
            "$doc.Close($false)",
        ),
        (Family::Sheet, false) => (
            format!(
                "$doc = $app.Workbooks.Open({}, 0, $true)",
                ps_literal(input)
            ),
            format!(
                "$doc.SaveAs({}, {XL_OPEN_XML_WORKBOOK})",
                ps_literal(output)
            ),
            "$doc.Close($false)",
        ),
        (Family::Sheet, true) => (
            format!(
                "$doc = $app.Workbooks.Open({}, 0, $true)",
                ps_literal(input)
            ),
            format!(
                "$doc.ExportAsFixedFormat({XL_TYPE_PDF}, {})",
                ps_literal(output)
            ),
            "$doc.Close($false)",
        ),
        (Family::Show, false) => (
            format!(
                "$doc = $app.Presentations.Open({}, -1, 0, 0)",
                ps_literal(input)
            ),
            format!(
                "$doc.SaveAs({}, {PP_SAVE_AS_OPEN_XML_PRESENTATION})",
                ps_literal(output)
            ),
            "$doc.Close()",
        ),
        (Family::Show, true) => (
            format!(
                "$doc = $app.Presentations.Open({}, -1, 0, 0)",
                ps_literal(input)
            ),
            format!("$doc.SaveAs({}, {PP_SAVE_AS_PDF})", ps_literal(output)),
            "$doc.Close()",
        ),
    };
    format!(
        r#"
try {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$app = $null
$doc = $null
$code = 0
try {{ $app = New-Object -ComObject {} }}
catch {{ [Console]::Error.WriteLine($_.Exception.Message); $code = 3 }}
if ($code -eq 0) {{
    try {{ $app.Visible = $false }} catch {{}}
    try {{ $app.DisplayAlerts = 0 }} catch {{}}
    try {{ {open} }}
    catch {{ [Console]::Error.WriteLine($_.Exception.Message); $code = 4 }}
}}
if ($code -eq 0) {{
    try {{ {save}; {close}; $doc = $null }}
    catch {{ [Console]::Error.WriteLine($_.Exception.Message); $code = 5 }}
}}
if ($null -ne $doc) {{ try {{ {close} }} catch {{}} }}
if ($null -ne $app) {{ try {{ $app.Quit() }} catch {{}} }}
exit $code
"#,
        ps_literal(prog_id)
    )
}

/// PowerShell 的单引号字符串（里面的单引号写两遍）；路径经 `-EncodedCommand` 传，
/// 不经过命令行转义
fn ps_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// PowerShell 的 `-EncodedCommand`：脚本的 UTF-16 小端字节再 Base64
fn encode_command(script: &str) -> String {
    let utf16_le: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    crate::tools::base64::encode_standard(&utf16_le)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个套件各找各的应用：三族文档各自的应用名、MS 与 WPS 两套 ProgID、mac 的包 ID
    #[test]
    fn apps_follow_the_family() {
        for family in [Family::Word, Family::Sheet, Family::Show] {
            assert!(msoffice_app(family).prog_id.ends_with(".Application"));
            assert!(wps_app(family).prog_id.starts_with('K'));
            assert_eq!(msoffice_app(family).family, family);
        }
        assert_eq!(msoffice_app(Family::Sheet).name, "Microsoft Excel");
        assert_eq!(wps_app(Family::Show).name, "WPS 演示");
        assert_eq!(
            msoffice_app(Family::Show).bundle_id,
            "com.microsoft.Powerpoint"
        );
        assert_eq!(wps_app(Family::Word).bundle_id, WPS_BUNDLE_ID);
    }

    /// 探测的不变量（哪台机器上都成立）：看一族时恰好「探到一份能用」或「给出一个原因」；WPS 在 mac 与
    /// Linux 上探到了也用不了、原因写明；三族都看时每族各有一条结论
    #[test]
    fn suite_detection_always_concludes() {
        for (suite, name) in [(&MSOFFICE_SUITE, "msoffice"), (&WPS_SUITE, "wps")] {
            for family in [Family::Word, Family::Sheet, Family::Show] {
                let probe = Probe {
                    family: Some(family),
                    path: None,
                    versions: false,
                };
                let found = detect_suite(suite, &probe);
                let usable = found
                    .installs
                    .iter()
                    .filter(|install| install.usable)
                    .count();
                assert!(
                    (usable == 1 && found.missing.is_empty())
                        || (usable == 0 && !found.missing.is_empty()),
                    "{name} {family:?}：{:?}",
                    found
                );
                for install in &found.installs {
                    assert_eq!(install.family, Some(family));
                    assert_eq!(install.version, "", "转换前的探测不问版本");
                    assert!(install.prog_id.ends_with(".Application"));
                    if !install.usable {
                        assert_eq!(install.note, found.missing);
                    }
                }
            }
            let found = detect_suite(
                suite,
                &Probe {
                    family: None,
                    path: None,
                    versions: false,
                },
            );
            // 三族都看：至多三份安装，每份要么能用、要么写明为什么用不了；三份都能用才没有原因
            let usable = found
                .installs
                .iter()
                .filter(|install| install.usable)
                .count();
            assert!(found.installs.len() <= 3, "{name}：{found:?}");
            assert!(
                found
                    .installs
                    .iter()
                    .all(|install| install.usable || !install.note.is_empty()),
                "{name}：{found:?}"
            );
            assert_eq!(found.missing.is_empty(), usable == 3, "{name}：{found:?}");
        }
        // 指了却找不到的路：原因里带上那个路径
        let probe = Probe {
            family: Some(Family::Word),
            path: Some("/no/such/office"),
            versions: false,
        };
        assert_eq!(
            detect_suite(&MSOFFICE_SUITE, &probe).missing,
            "指定的路径下找不到 Microsoft Word：/no/such/office"
        );
        assert_eq!(
            detect_suite(&WPS_SUITE, &probe).missing,
            "指定的路径下找不到 WPS 文字：/no/such/office"
        );
    }

    /// osascript 的报错：等超时与没授权各有一句人话（原话是 2026-12-10 在装了 PowerPoint 的 mac 上
    /// 实测到的——沙盒里的 Office 打开别的进程递来的文件时会弹「授予文件访问权限」，不点就等到超时）
    #[test]
    fn mac_automation_failures_are_explained() {
        let timed_out = "189:276: execution error: Microsoft PowerPoint got an error: AppleEvent timed out. (-1712)";
        assert_eq!(mac_failure_hint(timed_out), MAC_TIMEOUT_HINT);
        assert_eq!(
            mac_failure_hint(
                "execution error: Not authorized to send Apple events to System Events. (-1743)"
            ),
            MAC_NOT_AUTHORIZED_HINT
        );
        assert_eq!(
            mac_failure_hint(
                "execution error: Microsoft PowerPoint got an error: User canceled. (-128)"
            ),
            "自动化失败——文件可能含不支持的特性"
        );
    }

    /// `CurVer` 的解析、指路的文案
    #[test]
    fn version_and_absent_texts() {
        assert_eq!(
            version_from_prog_id(
                "\r\nHKEY_CLASSES_ROOT\\Word.Application\\CurVer\r\n    \
                     (Default)    REG_SZ    Word.Application.16\r\n\r\n"
            ),
            "16"
        );
        assert_eq!(
            version_from_prog_id("ERROR: The system was unable to find the specified registry key"),
            ""
        );
        let word = msoffice_app(Family::Word);
        assert_eq!(
            windows_absent(&word, None),
            "未检测到 Microsoft Word（COM 创建 Word.Application 失败）——安装后重试"
        );
        assert_eq!(linux_absent_office(&word, None), LINUX_NO_MS_OFFICE);
        assert_eq!(
            mac_absent_wps(&wps_app(Family::Word), None),
            WPS_NOT_FOUND_MAC
        );
        assert_eq!(
            linux_absent_wps(&wps_app(Family::Word), None),
            WPS_NOT_FOUND_LINUX
        );
    }

    /// COM 脚本：ProgID、路径、另存的格式码都在；路径里的单引号写两遍
    #[test]
    fn com_script_names_the_calls() {
        let script = com_script(
            "Word.Application",
            Family::Word,
            "C:\\in\\it's.doc",
            "C:\\out\\o.docx",
            false,
        );
        assert!(script.contains("New-Object -ComObject 'Word.Application'"));
        assert!(script.contains("$doc = $app.Documents.Open('C:\\in\\it''s.doc', $false, $true)"));
        assert!(script.contains("$doc.SaveAs2('C:\\out\\o.docx', 16)"));
        assert!(script.contains("$doc.Close($false)"));
        assert!(script.contains("exit $code"));

        let script = com_script("KET.Application", Family::Sheet, "i.xls", "o.xlsx", false);
        assert!(script.contains("$app.Workbooks.Open('i.xls', 0, $true)"));
        assert!(script.contains("$doc.SaveAs('o.xlsx', 51)"));
        let script = com_script("PowerPoint.Application", Family::Show, "i.ppt", "o.pptx", false);
        assert!(script.contains("$app.Presentations.Open('i.ppt', -1, 0, 0)"));
        assert!(script.contains("$doc.SaveAs('o.pptx', 24)"));
        assert!(script.contains("$doc.Close()"));

        let word_pdf = com_script("Word.Application", Family::Word, "i.docx", "o.pdf", true);
        assert!(word_pdf.contains("$doc.SaveAs2('o.pdf', 17)"));
        let excel_pdf = com_script("Excel.Application", Family::Sheet, "i.xlsx", "o.pdf", true);
        assert!(excel_pdf.contains("$doc.ExportAsFixedFormat(0, 'o.pdf')"));
        let ppt_pdf = com_script("PowerPoint.Application", Family::Show, "i.pptx", "o.pdf", true);
        assert!(ppt_pdf.contains("$doc.SaveAs('o.pdf', 32)"));
        assert_eq!(ps_literal("a'b"), "'a''b'");
    }

    /// `-EncodedCommand` 是 UTF-16 小端的 Base64；AppleScript 的字面量转义反斜杠与引号
    #[test]
    fn encodings() {
        assert_eq!(encode_command("ab"), "YQBiAA==");
        assert_eq!(as_literal("a\"b\\c"), "\"a\\\"b\\\\c\"");
        let script = applescript(
            "com.microsoft.Word",
            Family::Word,
            "/in/a.doc",
            "/out/a.docx",
            false,
        );
        assert!(script.starts_with("tell application id \"com.microsoft.Word\""));
        assert!(script.contains("set theDoc to open (POSIX file \"/in/a.doc\" as alias)"));
        assert!(script.contains("file name (POSIX file \"/out/a.docx\" as text)"));
        assert!(script.contains("close theDoc saving no"));
        assert!(script.contains("if not wasRunning then quit"));
        let script = applescript(
            "com.microsoft.Excel",
            Family::Sheet,
            "/in/a.xls",
            "/out/a.xlsx",
            false,
        );
        assert!(script.contains("set theDoc to active workbook"));
        assert!(script.contains("save as theDoc filename (POSIX file \"/out/a.xlsx\" as text)"));
        let script = applescript(
            "com.microsoft.Powerpoint",
            Family::Show,
            "/in/a.ppt",
            "/out/a.pptx",
            false,
        );
        assert!(script.contains("set theDoc to active presentation"));
        assert!(script.contains("save theDoc in (POSIX file \"/out/a.pptx\")"));
        let pdf_script = applescript(
            "com.microsoft.Word",
            Family::Word,
            "/in/a.docx",
            "/out/a.pdf",
            true,
        );
        assert!(pdf_script.contains("file format format PDF"));
    }
}
