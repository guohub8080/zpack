//! LibreOffice 引擎：`soffice --headless`，用一份一次性的隔离 profile（不与用户正开着的实例冲突，
//! 也不动他自己的配置）。产物先落在输出目录下的一个私有目录里，成功后改名顶到目标路径上。
//!
//! 探测（[`detect`]）回答「装了哪几份、各在哪」——同一个包 ID 的几个 .app、PATH 上好几处、注册表里
//! 几个版本各算一份，排在前面的先用。顺序（用户定案：不写死路径——不同用户安装位不同）：
//! ① 显式指路（`--libreoffice-path` 旗标、优先级列表里的 `libreoffice=路径`、`ZPACK_OFFICE_LIBREOFFICE_PATH`）
//!    ——指的位置找不到就报错，不悄悄回退到自动探测；② PATH 上的每一份；③ 平台动态解析（mac = Spotlight
//!    按包 ID 找到的每个 .app，/Applications/ 里的排前面；Windows = 注册表里的安装位 + 常见根、
//!    Linux = flatpak / snap 包装器）；④ 常见路径兜底。同一个文件（符号链接指向同一处的也算）只留
//! 第一次出现的那条。
//!
//! 探测不扫盘、也不遍历目录：问的都是现成的索引（Spotlight、注册表）与固定的几个位置，一次查询就把
//! 所有副本都拿回来——装了几份不影响探测的耗时。版本号是每份各问一次（.app 读 Info.plist、其余问
//! `--version`），只有 `office detect` 问，转换前不问。

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::contract::gopath;
use crate::tools::make_temp_dir;

use super::content;
use super::staged::RemoveTreeOnDrop;
use super::{Found, Install, Log, Probe, Request, SUITE_TIMEOUT, process};

/// 环境变量：显式指路 LibreOffice（根目录或 soffice 可执行文件）；旗标与点名在它之前
pub const LIBREOFFICE_PATH_ENV: &str = "ZPACK_OFFICE_LIBREOFFICE_PATH";

/// 这个引擎装的那份软件的叫法
const PRODUCT_NAME: &str = "LibreOffice";

/// 给了一个目录时，在里面找 soffice 的几个常见位置。
/// Windows 上 `.com` 是控制台版（转换日志与报错都往标准输出写），排在 `.exe` 前面
const SOFFICE_IN_DIRECTORY: [&[&str]; 7] = [
    &["program", "soffice.com"],
    &["program", "soffice.exe"],
    &["program", "soffice"],
    &["Contents", "MacOS", "soffice"],
    &["soffice.com"],
    &["soffice.exe"],
    &["bin", "soffice"],
];

/// PATH 上认的几个名字（Windows 的 soffice.com / soffice.exe，类 Unix 的 soffice）
const PATH_NAMES: [&str; 3] = ["soffice.com", "soffice.exe", "soffice"];

/// 常见路径兜底——发行版的包，与官方 tarball 解到 /opt 的那一种（Linux）
const LINUX_FALLBACKS: [&str; 3] = [
    "/usr/bin/soffice",
    "/usr/lib/libreoffice/program/soffice",
    "/opt/libreoffice/program/soffice",
];

/// 常见路径兜底——brew cask 与官方安装包的默认安装位（mac）
const MAC_FALLBACK: &str = "/Applications/LibreOffice.app/Contents/MacOS/soffice";

/// Windows 注册表里 LibreOffice 安装器写的安装位（HKLM 优先；用户级安装在 HKCU、32 位在 WOW6432Node）
const INSTALL_PATH_KEYS: [&str; 3] = [
    "HKLM\\SOFTWARE\\LibreOffice\\UNO\\InstallPath",
    "HKLM\\SOFTWARE\\WOW6432Node\\LibreOffice\\UNO\\InstallPath",
    "HKCU\\SOFTWARE\\LibreOffice\\UNO\\InstallPath",
];

/// Windows 上常见根下的 `LibreOffice\program`（注册表没写时兜底）
const PROGRAM_ROOTS: [&str; 3] = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"];

/// LibreOffice 在 mac 上的包 ID（Spotlight 按它找，任意安装位）
const SPOTLIGHT_BUNDLE_ID: &str = "org.libreoffice.script";

/// Linux 上的两种包装器：`(指路时也认的写法前缀, 应用 ID 或包名, 包装器自己的名字)`
const WRAPPERS: [(&str, &str, &str); 2] = [
    ("flatpak run ", "org.libreoffice.LibreOffice", "flatpak"),
    ("snap run ", "libreoffice", "snap"),
];

/// 探测到的一份：启动命令，加上顺手就知道的版本号（注册表的版本子键；探不到留空）
struct Candidate {
    command: Vec<String>,
    version: String,
}

/// 探测：本机装了哪几份 LibreOffice，排在前面的先用。指了路（旗标 / 点名 / 环境变量）就只认那一份；
/// `probe.versions` 时带上版本号
pub(super) fn detect(probe: &Probe<'_>) -> Found {
    let candidates = match explicit_text(probe.path) {
        Some(text) => command_at(&text).map_or_else(Vec::new, |command| {
            vec![Candidate {
                command,
                version: String::new(),
            }]
        }),
        None => all_candidates(),
    };
    if candidates.is_empty() {
        return Found::none(missing_reason(probe.path));
    }
    let installs = candidates
        .into_iter()
        .map(|candidate| {
            let mut install = Install::new(
                PRODUCT_NAME,
                shown_path(&candidate.command),
                candidate.command.clone(),
            );
            if probe.versions {
                // 注册表的版本子键是顺手就有的；其余的问它自己
                install.version = if candidate.version.is_empty() {
                    version_of(&candidate.command)
                } else {
                    candidate.version
                };
            }
            install
        })
        .collect();
    Found {
        installs,
        missing: String::new(),
    }
}

/// LibreOffice 引擎（[`super::ConvertFn`]）：拿探测到的那一份的启动命令，在隔离 profile 里转
pub(super) fn convert(
    install: &Install,
    input: &str,
    output: &str,
    request: &Request,
    log: Log<'_>,
) -> Result<(), String> {
    content::check_magic(input, request)?;
    let Some((program, soffice_args)) = install.command.split_first() else {
        return Err(missing_reason(None));
    };

    // 隔离 profile：一次性的，用完即删；预置只读无宏配置避免转换期间执行内嵌脚本或拉取外部链接
    let profile_dir = make_temp_dir("", "zpack-lo-profile-")
        .map_err(|mkdir_err| format!("无法建 LibreOffice 的临时 profile：{mkdir_err}"))?;
    let _profile_cleanup = RemoveTreeOnDrop::new(profile_dir.clone());
    let _ = write_isolated_profile_defaults(&profile_dir);

    // 产物先落在输出目录下的一个私有目录里（同一个文件系统，改名是原子的）——soffice 给产物起的名字
    // 是 `<输入基名>.<扩展>`，直接往目标目录里写会盖掉源文件旁边已有的同名文件
    let staging_dir = make_temp_dir(&gopath::dir(output), ".zpack-lo-")
        .map_err(|mkdir_err| format!("无法在输出目录建临时目录：{mkdir_err}"))?;
    let staging_text = path_text(&staging_dir);
    let _staging_cleanup = RemoveTreeOnDrop::new(staging_dir.clone());

    let run_soffice = |input_arg: &str| {
        let mut args: Vec<String> = soffice_args.to_vec();
        args.extend([
            "--headless".to_string(),
            "--norestore".to_string(),
            format!(
                "-env:UserInstallation={}",
                file_url(&path_text(&profile_dir))
            ),
            "--convert-to".to_string(),
            request.target_format(),
            "--outdir".to_string(),
            staging_text.clone(),
            input_arg.to_string(),
        ]);
        process::run(
            Command::new(program).args(&args),
            PRODUCT_NAME,
            Some(SUITE_TIMEOUT),
        )
    };

    let mut run_output = run_soffice(input)?;
    let mut produced = if run_output.exit_code == 0 {
        locate_produced(Path::new(&staging_text), input, request)
    } else {
        None
    };

    // 兼容部分在线文档工具导出的带 data-descriptor 未压缩 ZIP 条目的 OOXML/ODF：重打标准 ZIP 自动重试一次
    if produced.is_none()
        && let Some(repacked_input) = try_repack_zip_package(input, &profile_dir)
    {
        log("检测到 ZIP 包结构不被 LibreOffice 直接接受，正在重打包标准容器后重试".to_string());
        let repacked_text = path_text(&repacked_input);
        run_output = run_soffice(&repacked_text)?;
        if run_output.exit_code == 0 {
            produced = locate_produced(Path::new(&staging_text), &repacked_text, request);
        }
    }

    if run_output.exit_code != 0 {
        return Err(format!(
            "LibreOffice 转换失败（退出码 {}）：{}",
            run_output.exit_code,
            run_output.last_line()
        ));
    }
    let final_produced =
        produced.ok_or_else(|| format!("LibreOffice 没有产出文件：{}", run_output.last_line()))?;
    std::fs::rename(&final_produced, output).map_err(|rename_err| {
        format!(
            "LibreOffice 产物归位失败: {}",
            gopath::go_path_error("rename", output, &rename_err)
        )
    })?;
    Ok(())
}

/// 在临时 profile 中写入禁用自动链接刷新的最小偏好配置
fn write_isolated_profile_defaults(profile_dir: &Path) -> std::io::Result<()> {
    let user_dir = profile_dir.join("user");
    std::fs::create_dir_all(&user_dir)?;
    let config_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop></item>
  <item oor:path="/org.openoffice.Office.Writer/Content/Update"><prop oor:name="Link" oor:op="fuse"><value>0</value></prop></item>
</oor:items>
"#;
    std::fs::write(user_dir.join("registrymodifications.xcu"), config_xml)
}

/// 将带 data-descriptor 的 OOXML / ODF 包重打包为标准 Deflate ZIP 以供 LibreOffice 重试
fn try_repack_zip_package(input: &str, temp_root: &Path) -> Option<PathBuf> {
    use std::io::{Read, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipArchive, ZipWriter};

    let source_file = std::fs::File::open(input).ok()?;
    let mut archive = ZipArchive::new(source_file).ok()?;
    if archive.is_empty() {
        return None;
    }
    let repack_dir = temp_root.join("repacked");
    std::fs::create_dir_all(&repack_dir).ok()?;
    let file_name = Path::new(input)
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("repacked.docx"));
    let dest_path = repack_dir.join(file_name);
    let out_file = std::fs::File::create(&dest_path).ok()?;
    let mut writer = ZipWriter::new(out_file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut total_bytes = 0u64;
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).ok()?;
        if entry.is_dir() {
            continue;
        }
        if entry.size() > super::xml_lite::MAX_PACKAGE_ENTRY_BYTES {
            return None;
        }
        let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        let mut buf = Vec::new();
        entry
            .take(super::xml_lite::MAX_PACKAGE_ENTRY_BYTES + 1)
            .read_to_end(&mut buf)
            .ok()?;
        total_bytes = total_bytes.saturating_add(buf.len() as u64);
        if total_bytes > super::xml_lite::MAX_PACKAGE_TOTAL_BYTES {
            return None;
        }
        let opts = if name == "mimetype" { stored } else { deflated };
        writer.start_file(&name, opts).ok()?;
        writer.write_all(&buf).ok()?;
    }
    writer.finish().ok()?;
    Some(dest_path)
}

/// 探测 LibreOffice 的启动命令（argv）——排最前的那一份；找不到时返回的文案就是对外的 error_info
pub fn resolve_command(explicit_path: Option<&str>) -> Result<Vec<String>, String> {
    let probe = Probe {
        family: None,
        path: explicit_path,
        versions: false,
    };
    detect(&probe)
        .installs
        .into_iter()
        .next()
        .map(|install| install.command)
        .ok_or_else(|| missing_reason(explicit_path))
}

/// 一份都没有时的原因：指了路就是「指定的位置找不到」，没指就是「未检测到」加安装提示
fn missing_reason(explicit_path: Option<&str>) -> String {
    match explicit_text(explicit_path) {
        Some(text) => format!(
            "指定的 LibreOffice 路径下找不到 soffice：{text}（根目录或 soffice 可执行文件都可以）"
        ),
        None => format!(
            "未检测到 LibreOffice（{}）——也可设置 {LIBREOFFICE_PATH_ENV} 显式指定",
            install_hint()
        ),
    }
}

/// 显式指路的原文：点名的路径优先，其次环境变量；去首尾的引号与空白，空的当没给
fn explicit_text(explicit_path: Option<&str>) -> Option<String> {
    let text = explicit_path
        .map(str::to_string)
        .or_else(|| std::env::var(LIBREOFFICE_PATH_ENV).ok())?;
    let trimmed =
        text.trim_matches(|character: char| character == '"' || character.is_whitespace());
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 指向的一个位置：包装器的写法（`flatpak run …`）、可执行文件、或装着它的目录
fn command_at(text: &str) -> Option<Vec<String>> {
    if let Some(wrapper) = WRAPPERS
        .iter()
        .find(|(prefix, _, _)| text.starts_with(prefix))
    {
        return wrapper_command(wrapper.2, text[wrapper.0.len()..].trim());
    }
    let path = Path::new(text);
    if !std::fs::metadata(path).ok()?.is_dir() {
        return Some(vec![text.to_string()]);
    }
    SOFFICE_IN_DIRECTORY.iter().find_map(|segments| {
        let binary = segments
            .iter()
            .fold(path.to_path_buf(), |acc, seg| acc.join(seg));
        is_file(&binary).then(|| vec![path_text(&binary)])
    })
}

/// 平台包装器的启动命令（flatpak / snap 在 PATH 上才认）
fn wrapper_command(launcher: &str, target: &str) -> Option<Vec<String>> {
    process::find_on_path(&[launcher])
        .map(|launcher| vec![launcher, "run".to_string(), target.to_string()])
}

/// 自动探测链上能找到的每一份，按先后排：PATH → 平台动态解析 → 常见路径兜底；同一份只留第一次出现
fn all_candidates() -> Vec<Candidate> {
    let mut found: Vec<Candidate> = process::all_on_path(&PATH_NAMES)
        .into_iter()
        .map(|binary| Candidate {
            command: vec![binary],
            version: String::new(),
        })
        .collect();
    found.extend(platform_candidates());
    for fallback in fallbacks() {
        if is_file(Path::new(fallback)) {
            found.push(Candidate {
                command: vec![(*fallback).to_string()],
                version: String::new(),
            });
        }
    }
    dedupe(found)
}

/// 常见路径兜底（按平台）。Windows 上没有：注册表与 Program Files 都不写的是绿色解压版，放哪儿的都有——
/// 不去猜（更不扫盘），用 `--libreoffice-path` 指路
fn fallbacks() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &[MAC_FALLBACK]
    } else if cfg!(windows) {
        &[]
    } else {
        &LINUX_FALLBACKS
    }
}

/// 平台动态解析那一层
fn platform_candidates() -> Vec<Candidate> {
    if cfg!(target_os = "macos") {
        return mac_candidates();
    }
    if cfg!(windows) {
        return windows_candidates();
    }
    // Linux：flatpak / snap 包装器（发行版自己的包在常见路径兜底里）
    WRAPPERS
        .iter()
        .filter_map(|(_, target, launcher)| wrapper_command(launcher, target))
        .map(|command| Candidate {
            command,
            version: String::new(),
        })
        .collect()
}

/// mac：Spotlight 按包 ID 找到的每个 .app——任意安装位置（含非 /Applications 的卷）。装了好几份时
/// /Applications 那份排前面，其余按路径排（Spotlight 给的顺序每次可能不同，这里定死）
fn mac_candidates() -> Vec<Candidate> {
    let mut apps = process::spotlight_apps(SPOTLIGHT_BUNDLE_ID);
    apps.sort_by_key(|app| (!app.starts_with("/Applications/"), app.clone()));
    apps.iter()
        .filter_map(|app| {
            let binary = Path::new(app).join("Contents/MacOS/soffice");
            is_file(&binary).then(|| Candidate {
                command: vec![path_text(&binary)],
                version: String::new(),
            })
        })
        .collect()
}

/// Windows：注册表里的各个安装位（并装的几个版本都在）→ 常见根。只查这两处、不扫盘——Go 版会把
/// C: 到 Z: 每个盘符根下的 `LibreOffice\program` 都试一遍，光驱、断开的网络盘上一次 stat 能卡好几秒
fn windows_candidates() -> Vec<Candidate> {
    let mut found = registry_candidates();
    for root in PROGRAM_ROOTS
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter(|root| !root.is_empty())
    {
        let directory = PathBuf::from(root).join("LibreOffice").join("program");
        if let Some(binary) = soffice_in(&directory) {
            found.push(Candidate {
                command: vec![binary],
                version: String::new(),
            });
        }
    }
    found
}

/// 注册表里的各个安装位：整棵子树递归来查——默认值是当前这份，版本子键（「24.8」）是并装的别的版本。
/// 经 `chcp 65001` 把输出换成 UTF-8——中文的安装目录在系统代码页下解不回来
fn registry_candidates() -> Vec<Candidate> {
    INSTALL_PATH_KEYS
        .iter()
        .filter_map(|key| {
            let output = process::run(
                Command::new("cmd").args([
                    "/d",
                    "/c",
                    &format!("chcp 65001 >nul & reg query {key} /s"),
                ]),
                "注册表（reg）",
                None,
            )
            .ok()?;
            Some(
                registry_install_dirs(&output.stdout_text())
                    .into_iter()
                    .filter_map(|(directory, version)| {
                        soffice_near(&directory).map(|binary| Candidate {
                            command: vec![binary],
                            version,
                        })
                    })
                    .collect::<Vec<Candidate>>(),
            )
        })
        .flatten()
        .collect()
}

/// `reg query … /s` 的输出里的各个安装位：`(目录, 版本)`。键头一行（`HKEY_…`）下面的 `REG_SZ` 是它记的
/// 安装位；键名的最后一段是版本号（根键那一段是 `InstallPath`，不算版本）
fn registry_install_dirs(reg_output: &str) -> Vec<(String, String)> {
    let mut key = String::new();
    let mut found: Vec<(String, String)> = Vec::new();
    for line in reg_output.lines() {
        let line = line.trim();
        if line.starts_with("HKEY_") {
            key = line.to_string();
            continue;
        }
        let Some((_, value)) = line.split_once("REG_SZ") else {
            continue;
        };
        let directory = value.trim();
        if directory.is_empty() {
            continue;
        }
        let version = key
            .rsplit('\\')
            .next()
            .filter(|last| *last != "InstallPath")
            .unwrap_or_default()
            .to_string();
        found.push((directory.to_string(), version));
    }
    found
}

/// 去重：同一个文件只留第一次出现的那条——按真实路径比（符号链接指向同一处的算同一份）；
/// 包装命令整条相同才算
fn dedupe(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut seen: Vec<String> = Vec::new();
    candidates
        .into_iter()
        .filter(|candidate| {
            let key = match candidate.command.as_slice() {
                [program] => std::fs::canonicalize(program)
                    .map(|real| real.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| program.clone()),
                _ => candidate.command.join(" "),
            };
            if seen.contains(&key) {
                return false;
            }
            seen.push(key);
            true
        })
        .collect()
}

/// `install.path` 给人看、给 GUI 回传当点名用：一份可执行文件就是它的路径；包装命令写成一行
fn shown_path(command: &[String]) -> String {
    command.join(" ")
}

/// 一份安装的版本号：.app 包里的读 Info.plist（不起 soffice）；其余的问它自己（`--version`）。
/// 探不到留空
fn version_of(command: &[String]) -> String {
    let Some(program) = command.first() else {
        return String::new();
    };
    if let Some(bundle) = mac_bundle(Path::new(program)) {
        return process::bundle_version(&bundle);
    }
    let Ok(run_output) = process::run(
        Command::new(program).args(&command[1..]).arg("--version"),
        PRODUCT_NAME,
        Some(process::VERSION_TIMEOUT),
    ) else {
        return String::new();
    };
    if run_output.exit_code == 0 {
        version_from_banner(&run_output.stdout_text())
    } else {
        String::new()
    }
}

/// `--version` 的头一行形如 `LibreOffice 26.2.3.2 70e089b1…`：取第二个词；不像这个样子就当探不到
fn version_from_banner(banner: &str) -> String {
    let mut words = banner.split_whitespace();
    match (words.next(), words.next()) {
        (Some(product), Some(version)) if product == PRODUCT_NAME => version.to_string(),
        _ => String::new(),
    }
}

/// 可执行文件所在的 .app 包（`…/LibreOffice.app/Contents/MacOS/soffice` → `…/LibreOffice.app`）
fn mac_bundle(program: &Path) -> Option<PathBuf> {
    program
        .ancestors()
        .find(|ancestor| ancestor.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf)
}

/// 安装位附近的 soffice：InstallPath 记的是 program 目录，记成根目录的也认
fn soffice_near(directory: &str) -> Option<String> {
    [
        "soffice.com",
        "soffice.exe",
        "program/soffice.com",
        "program/soffice.exe",
    ]
    .iter()
    .find_map(|candidate| {
        let binary = Path::new(directory).join(candidate);
        is_file(&binary).then(|| path_text(&binary))
    })
}

/// program 目录里的 soffice（控制台版优先）
fn soffice_in(directory: &Path) -> Option<String> {
    ["soffice.com", "soffice.exe"].iter().find_map(|candidate| {
        let binary = directory.join(candidate);
        is_file(&binary).then(|| path_text(&binary))
    })
}

/// 没装时的安装提示（按平台）
fn install_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "brew install --cask libreoffice"
    } else if cfg!(windows) {
        "LibreOffice 官网"
    } else {
        "apt install libreoffice 或包管理器等价命令"
    }
}

/// soffice 的产物：按它的起名规矩是 `<私有目录>/<输入基名>.<目标扩展名>`；名字对不上时，
/// 目录里恰好只有一个文件就是它（输入名里有它不认的字符时它会换个名字）
fn locate_produced(staging_dir: &Path, input: &str, request: &Request) -> Option<PathBuf> {
    let stem = Path::new(input).file_stem()?;
    let expected = staging_dir.join(format!(
        "{}{}",
        stem.to_string_lossy(),
        request.output_extension
    ));
    if is_file(&expected) {
        return Some(expected);
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(staging_dir)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .collect();
    match entries.len() {
        1 => Some(entries.remove(0)),
        _ => None,
    }
}

/// 路径按 UTF-8 读出来（有损）
fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `file://` 形态的 URL：卷符路径补前导斜杠（`file:///C:/…`），空格与非 ASCII 按字节转义。
/// 手拼的话 Windows 的 `C:\…` 会变成畸形 URI，LibreOffice 的 profile 初始化跟着失败
fn file_url(path: &str) -> String {
    let slashes = path.replace('\\', "/");
    let slashes = if slashes.starts_with('/') {
        slashes
    } else {
        format!("/{slashes}")
    };
    let mut url = String::from("file://");
    for (segment_idx, segment) in slashes.split('/').enumerate() {
        if segment_idx > 0 {
            url.push('/');
        }
        url.push_str(&encode_segment(segment));
    }
    url
}

/// URL 路径里的一段：字母数字与 `-._~$&+,:;=@` 原样保留，其余按 UTF-8 字节转义
fn encode_segment(segment: &str) -> String {
    segment
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~$&+,:;=@".contains(&byte) {
                (char::from(byte)).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::Family;

    /// 指路：可执行文件就是它；目录里按常见位置找（Windows 的 program、mac 的 .app）；包装器的写法
    /// 与指了的目录都认；都没有就报错
    #[test]
    fn explicit_path_resolves_or_fails() {
        let base = std::env::temp_dir().join(format!("zpack-office-lo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let install = base.join("LibreOffice.app").join("Contents").join("MacOS");
        std::fs::create_dir_all(&install).expect("建目录");
        std::fs::write(install.join("soffice"), b"bin").expect("造文件");
        let bundle = base.join("LibreOffice.app").to_string_lossy().into_owned();

        assert_eq!(
            command_at(&bundle),
            Some(vec![install.join("soffice").to_string_lossy().into_owned()])
        );
        let binary = install.join("soffice").to_string_lossy().into_owned();
        assert_eq!(command_at(&binary), Some(vec![binary.clone()]));
        assert_eq!(command_at(&base.join("nowhere").to_string_lossy()), None);

        // 指了却找不到就报错，不回退到自动探测（哪怕机器上别处装着）
        let missing = resolve_command(Some(&base.join("nowhere").to_string_lossy()))
            .expect_err("指的位置没有 soffice");
        assert!(
            missing.starts_with("指定的 LibreOffice 路径下找不到 soffice："),
            "{missing}"
        );
        assert_eq!(explicit_text(Some(" \" ")), None, "只有引号与空白等于没给");
        assert_eq!(
            explicit_text(Some(" '/opt/lo' ")),
            Some("'/opt/lo'".to_string())
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 注册表输出、`--version` 的头一行、产物的起名、profile 的 URL
    #[test]
    fn parsing_helpers() {
        let reg_output = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\LibreOffice\\UNO\\InstallPath\r\n    \
                     (Default)    REG_SZ    C:\\Program Files\\LibreOffice\\program\r\n\r\n \
             HKEY_LOCAL_MACHINE\\SOFTWARE\\LibreOffice\\UNO\\InstallPath\\24.8\r\n    \
                     (Default)    REG_SZ    D:\\Apps\\LibreOffice 24.8\\program\r\n    \
                     BuildId    REG_DWORD    0x1\r\n\r\n";
        assert_eq!(
            registry_install_dirs(reg_output),
            vec![
                (
                    "C:\\Program Files\\LibreOffice\\program".to_string(),
                    String::new()
                ),
                (
                    "D:\\Apps\\LibreOffice 24.8\\program".to_string(),
                    "24.8".to_string()
                ),
            ]
        );
        assert_eq!(
            registry_install_dirs("    InstallPath    REG_DWORD    0x1\r\n"),
            Vec::new()
        );

        assert_eq!(
            version_from_banner(
                "LibreOffice 26.2.3.2 70e089b17412e4cb7773e41413306b17a2328c34\n\n"
            ),
            "26.2.3.2"
        );
        assert_eq!(
            version_from_banner("libreoffice 25.8"),
            "",
            "不是它的横幅不当版本"
        );
        assert_eq!(version_from_banner("LibreOffice\n"), "");
        assert_eq!(version_from_banner(""), "");

        assert_eq!(
            file_url("/var/folders/a b/T/p"),
            "file:///var/folders/a%20b/T/p"
        );
        assert_eq!(
            file_url("C:\\Users\\张\\Temp\\p"),
            "file:///C:/Users/%E5%BC%A0/Temp/p"
        );

        let base =
            std::env::temp_dir().join(format!("zpack-office-produced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("建目录");
        let request = Request {
            family: Family::Sheet,
            alias: false,
            input_extension: ".xls".to_string(),
            output_extension: ".xlsx".to_string(),
        };
        assert_eq!(locate_produced(&base, "/in/legacy.xls", &request), None);
        std::fs::write(base.join("legacy.xlsx"), b"x").expect("造产物");
        assert_eq!(
            locate_produced(&base, "/in/legacy.xls", &request),
            Some(base.join("legacy.xlsx"))
        );
        std::fs::remove_file(base.join("legacy.xlsx")).unwrap();
        std::fs::write(base.join("renamed.xlsx"), b"x").expect("造产物");
        assert_eq!(
            locate_produced(&base, "/in/legacy.xls", &request),
            Some(base.join("renamed.xlsx")),
            "名字对不上、目录里只有一个文件时就是它"
        );
        std::fs::write(base.join("another.xlsx"), b"x").expect("造第二个");
        assert_eq!(locate_produced(&base, "/in/legacy.xls", &request), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 装了好几份：每个都列出来、顺序不变；符号链接指向同一处的只算一份；包装命令整条相同才算重复
    /// （建符号链接要类 Unix）
    #[cfg(unix)]
    #[test]
    fn duplicates_are_listed_once() {
        let base = std::env::temp_dir().join(format!("zpack-office-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let first = base.join("LibreOffice.app").join("Contents").join("MacOS");
        let second = base.join("LibreOffice 24.8").join("program");
        let linked = base.join("linked");
        for directory in [&first, &second, &linked] {
            std::fs::create_dir_all(directory).expect("建目录");
        }
        std::fs::write(first.join("soffice"), b"bin").expect("造文件");
        std::fs::write(second.join("soffice"), b"bin").expect("造文件");
        std::os::unix::fs::symlink(first.join("soffice"), linked.join("soffice"))
            .expect("建符号链接");

        let candidate = |path: &Path, version: &str| Candidate {
            command: vec![path_text(path)],
            version: version.to_string(),
        };
        let listed = dedupe(vec![
            candidate(&first.join("soffice"), ""),
            candidate(&second.join("soffice"), "24.8"),
            candidate(&linked.join("soffice"), ""),
            candidate(&first.join("soffice"), ""),
        ]);
        assert_eq!(listed.len(), 2, "链接到同一份的只算一份");
        assert_eq!(listed[0].command, vec![path_text(&first.join("soffice"))]);
        assert_eq!(listed[1].version, "24.8");

        let wrapper = |launcher: &str| Candidate {
            command: vec![
                launcher.to_string(),
                "run".to_string(),
                "org.libreoffice.LibreOffice".to_string(),
            ],
            version: String::new(),
        };
        assert_eq!(
            dedupe(vec![
                wrapper("/usr/bin/flatpak"),
                wrapper("/usr/bin/flatpak")
            ])
            .len(),
            1
        );
        assert_eq!(
            shown_path(&[
                "/usr/bin/flatpak".to_string(),
                "run".to_string(),
                "x".to_string()
            ]),
            "/usr/bin/flatpak run x"
        );
        assert_eq!(
            mac_bundle(Path::new(
                "/Applications/LibreOffice.app/Contents/MacOS/soffice"
            )),
            Some(PathBuf::from("/Applications/LibreOffice.app"))
        );
        assert_eq!(mac_bundle(Path::new("/usr/bin/soffice")), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 探测的范围：指了路只认那一份；这一台的 LibreOffice 真装在哪由集成测试去看
    #[test]
    fn probe_honours_the_pointed_path() {
        let nowhere = Probe {
            family: None,
            path: Some("/no/such/libreoffice"),
            versions: false,
        };
        let found = detect(&nowhere);
        assert!(found.installs.is_empty());
        assert!(
            found
                .missing
                .starts_with("指定的 LibreOffice 路径下找不到 soffice：/no/such/libreoffice"),
            "{}",
            found.missing
        );
        assert_eq!(
            missing_reason(None),
            format!(
                "未检测到 LibreOffice（{}）——也可设置 {LIBREOFFICE_PATH_ENV} 显式指定",
                install_hint()
            )
        );
        // 不指路、不带版本：探到的每一份都能拿来转（有启动命令），原因留空或者有安装提示
        let found = detect(&Probe::default());
        for install in &found.installs {
            assert!(!install.command.is_empty(), "{install:?}");
            assert!(install.usable);
            assert_eq!(install.version, "", "转换前的探测不问版本");
            assert_eq!(install.label, PRODUCT_NAME);
        }
        if found.installs.is_empty() {
            assert!(found.missing.starts_with("未检测到 LibreOffice"));
        } else {
            assert!(found.missing.is_empty());
        }
    }
}
