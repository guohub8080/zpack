//! office 家族的引擎：旧格式文档转 OOXML——doc / wps → docx、xls / et → xlsx、ppt / dps → pptx。
//!
//! 每个引擎是两个函数：**探测**（[`DetectFn`]——本机装了哪几份、各在哪、能不能用）与**转换**
//! （[`ConvertFn`]——拿一份探测出来的安装去转）。四个引擎各自独立、签名相同；[`Engine`] 给它们配上
//! 名字。一次转换 = 探测 → 选一份 → 转换：[`convert`] 拿一份优先级列表按顺序试，调度里不看是哪个引擎。
//!
//! 四个引擎：
//! - 内置 = `office_oxide`（MIT OR Apache-2.0，纯 Rust，自带读取上限与坏文件的宽容读取）。不依赖本机
//!   装了什么，缺省走它；复杂格式会丢东西——要保真用本机的套件。Go 侧经 C ABI 链的是这个库的静态库、
//!   产物分「纯构建报需完整版」与「完整版」；这里直接依赖 crate，不分构建形态、也不走 FFI
//! - 本机的 Microsoft Office / WPS / LibreOffice：可能装了好几份，全部列出来、排在前面的先用；各家效果
//!   不同（`--try-*` 点名一个，`--engine-priority` 给一份先后顺序，`引擎=路径` 点名其中一份安装）；
//!   `zpack office detect` 把探测结果出成 JSON
//!
//! `.wps / .et / .dps` 是现代 WPS 的文件，与 MS 旧格式同构——按对应的 MS 格式解析，结果的
//! `source_format` 记成 `doc(wps)` 这种形态。缺省一律内置引擎，不碰用户的桌面软件；只有用户点了
//! 外部引擎才去探测、去起外部进程。
//!
//! 比 Go 多做对的（实测见 AGENTS.md「Rust 换栈」P4 第五件）：
//! - 族匹配按内容核对：扩展名与容器不符的文件（`sheet.xls` 改名 `.doc`）Go 报成功、转出一个装着
//!   表格的 docx；内置引擎看容器里到底是哪一种文档，不符就拒绝
//! - 产物一律先写临时文件、成功才改名顶上去：失败不留半成品，也不动输出路径上已有的文件
//! - LibreOffice 在私有目录里转：Go 把 soffice 的输出目录设成目标所在目录，产物名固定是
//!   `<输入基名>.<扩展>`——源文件旁边已有的同名文件会被 soffice 覆盖后再被改名拿走
//! - `--libreoffice-path` 指的位置找不到 soffice 时报错；Go 静默回退到自动探测
//! - 外部引擎也先看内容是不是 Office 容器：Go 把 7 个字节的垃圾交给 LibreOffice，转出一个报成功的
//!   「文档」；四个引擎对「什么算 doc」现在是同一个口径
//! - 探测、引擎优先级、装了多份时点名一份（Go 都没有）

use std::time::Duration;

use crate::contract::gopath;

mod builtin;
mod content;
pub mod extract;
pub mod font;
mod font_areas;
pub mod images;
pub mod libreoffice;
pub mod ofd;
pub mod ooxml;
pub(crate) mod process;
pub mod sheet;
pub(crate) mod staged;
mod suite;
pub(crate) mod xml_lite;

/// 外部套件最多等多久：文档再大、机器再慢也够转完；到点没结束多半是弹了个看不见的对话框
const SUITE_TIMEOUT: Duration = Duration::from_secs(600);

/// 过程日志的出口（命令面接到 stderr）
pub type Log<'a> = &'a dyn Fn(String);

/// 输入矩阵的一条：`(扩展名, 族, 是不是 WPS 别名)`。
/// 现代 WPS 的文件与 MS 旧格式同构——.wps = doc / .et = xls / .dps = ppt
const LEGACY_INPUTS: [(&str, Family, bool); 6] = [
    (".doc", Family::Word, false),
    (".wps", Family::Word, true),
    (".xls", Family::Sheet, false),
    (".et", Family::Sheet, true),
    (".ppt", Family::Show, false),
    (".dps", Family::Show, true),
];

/// 本机的一份安装：引擎探测出来的，也是转换时拿去用的
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// 给人看的叫法："LibreOffice" / "Microsoft Word"（版本另记）
    pub label: String,
    /// 版本号；探不到留空
    pub version: String,
    /// 落点：应用包或可执行文件的路径；内置引擎留空
    pub path: String,
    /// 管哪一族文档：套件按应用分（Word 管 doc）；内置与 LibreOffice 三族都管，记空
    pub family: Option<Family>,
    /// 这台机器上这份安装能不能用来转换
    pub usable: bool,
    /// 用不了的原因（能用时留空）
    pub note: String,
    /// 启动命令（LibreOffice：soffice，flatpak / snap 是包装命令；套件不用）
    pub command: Vec<String>,
    /// Windows 的 COM ProgID（套件用）
    pub prog_id: String,
    /// mac 的包 ID（套件用）
    pub bundle_id: String,
}

impl Install {
    /// 一份能用、三族都管的安装（内置引擎与 LibreOffice）
    pub(crate) fn new(label: &str, path: String, command: Vec<String>) -> Self {
        Self {
            label: label.to_string(),
            version: String::new(),
            path,
            family: None,
            usable: true,
            note: String::new(),
            command,
            prog_id: String::new(),
            bundle_id: String::new(),
        }
    }
}

/// 一次探测的结果
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Found {
    /// 装了哪几份（已经按族筛过、按先后排好——排在前面的先用）
    pub installs: Vec<Install>,
    /// 一份都用不了时的原因（没装 / 这个平台用不了）；用得了时留空
    pub missing: String,
}

impl Found {
    /// 一份都没有：`missing` 是原因
    pub(crate) fn none(missing: impl Into<String>) -> Self {
        Self {
            installs: Vec::new(),
            missing: missing.into(),
        }
    }

    /// 只有一份
    pub(crate) fn one(install: Install) -> Self {
        Self {
            installs: vec![install],
            missing: String::new(),
        }
    }
}

/// 探测的范围：看哪一族的安装（空 = 三族都看）、有没有点名一份（只认那一份）、要不要带版本号。
/// 版本号只有 `office detect` 要——可能得问软件本身，每次转换前不问
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Probe<'a> {
    pub family: Option<Family>,
    pub path: Option<&'a str>,
    pub versions: bool,
}

impl Probe<'_> {
    /// 要看哪几族的安装：指定了一族就只看它，否则三族都看
    pub(crate) fn families(self) -> impl Iterator<Item = Family> {
        [Family::Word, Family::Sheet, Family::Show]
            .into_iter()
            .filter(move |family| self.family.is_none_or(|wanted| wanted == *family))
    }
}

/// 引擎的转换函数：拿一份安装去转。产物写到 `output`，失败返回的文案就是对外的 error_info
pub type ConvertFn = fn(&Install, &str, &str, &Request, Log<'_>) -> Result<(), String>;

/// 引擎的探测函数：本机装了哪几份（[`Probe`] 说看哪一族、有没有点名一份、要不要版本号）
pub type DetectFn = fn(&Probe<'_>) -> Found;

/// 一个引擎：名字加探测函数与转换函数。优先级列表就是 [`Pick`] 的切片
#[derive(Debug, Clone, Copy)]
pub struct Engine {
    /// `--engine-priority` 里写的名字
    pub name: &'static str,
    /// 中文叫法（日志与报错里用）
    pub label: &'static str,
    /// 结果 JSON 里 `engine` 字段的值；内置引擎没有这个字段（沿用 Go 的输出契约）
    pub result_name: Option<&'static str>,
    /// 探测：本机装了哪几份
    pub detect: DetectFn,
    /// 转换
    pub convert: ConvertFn,
}

/// 同名的就是同一个引擎（函数指针比地址没有意义）
impl PartialEq for Engine {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Engine {}

/// 内置引擎：`office_oxide`
pub const BUILTIN: Engine = Engine {
    name: "builtin",
    label: "内置引擎",
    result_name: None,
    detect: builtin::detect,
    convert: builtin::convert,
};

/// 本机的 Microsoft Office
pub const MSOFFICE: Engine = Engine {
    name: "msoffice",
    label: "Microsoft Office",
    result_name: Some("msoffice"),
    detect: suite::detect_msoffice,
    convert: suite::convert_msoffice,
};

/// 本机的 WPS Office
pub const WPS: Engine = Engine {
    name: "wps",
    label: "WPS",
    result_name: Some("wps"),
    detect: suite::detect_wps,
    convert: suite::convert_wps,
};

/// 本机的 LibreOffice
pub const LIBREOFFICE: Engine = Engine {
    name: "libreoffice",
    label: "LibreOffice",
    result_name: Some("libreoffice"),
    detect: libreoffice::detect,
    convert: libreoffice::convert,
};

/// 全部引擎（`--engine-priority` 的可选项；`office detect` 与报错文案里按这个顺序列）
pub const ENGINES: [Engine; 4] = [BUILTIN, MSOFFICE, WPS, LIBREOFFICE];

/// `--engine-priority` 可选的名字，拼进报错文案
pub const ENGINE_NAMES: &str = "builtin、msoffice、wps、libreoffice";

/// 优先级列表里的一项：哪个引擎，有没有点名一份安装（`引擎=路径`）。不点名 = 探测到的里排最前、
/// 能用的那一份
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub engine: Engine,
    pub path: Option<String>,
}

/// 转换结果：成功信封的 data 载荷按这个顺序出字段
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertResult {
    pub input: String,
    pub output: String,
    /// 结果 JSON 里 `engine` 字段的值（msoffice / wps / libreoffice）；内置引擎没有这个字段
    pub engine: Option<&'static str>,
    pub source_format: String,
    pub target_format: String,
    pub size_bytes: u64,
}

/// 名字 → 引擎（大小写不计）
pub fn find_engine(name: &str) -> Option<Engine> {
    ENGINES
        .iter()
        .find(|engine| engine.name.eq_ignore_ascii_case(name))
        .copied()
}

/// `--engine-priority` 的值 → 优先级列表：逗号分隔，每一项是引擎名或 `引擎=路径`（点名一份安装）。
/// 大小写不计、两头的空白与空项不计、重复的只留排在前面的那个。过不了的文案就是对外的 error_info
pub fn parse_priority(text: &str) -> Result<Vec<Pick>, String> {
    let mut picks: Vec<Pick> = Vec::new();
    for word in text.split(',') {
        let word = word.trim();
        if word.is_empty() {
            continue;
        }
        let (name, path) = word.split_once('=').map_or((word, None), |(name, path)| {
            let path = path.trim();
            (name.trim(), (!path.is_empty()).then_some(path))
        });
        let Some(engine) = find_engine(name) else {
            return Err(format!(
                "--engine-priority 里有不认识的引擎：{name}（可选：{ENGINE_NAMES}）"
            ));
        };
        let pick = Pick {
            engine,
            path: path.map(str::to_string),
        };
        if !picks.contains(&pick) {
            picks.push(pick);
        }
    }
    if picks.is_empty() {
        return Err(format!(
            "--engine-priority 至少要有一个引擎（可选：{ENGINE_NAMES}）"
        ));
    }
    Ok(picks)
}

/// 四个引擎各探一遍（三族都看、不点名、带版本号）：`office detect` 的数据
pub fn detect_all() -> Vec<(Engine, Found)> {
    let probe = Probe {
        family: None,
        path: None,
        versions: true,
    };
    ENGINES
        .iter()
        .map(|engine| (*engine, (engine.detect)(&probe)))
        .collect()
}

/// 探测得到能用的 LibreOffice 吗（装在 PATH、常见位置、Spotlight 找得到、或注册表写了安装位都算）
pub fn libreoffice_available() -> bool {
    (LIBREOFFICE.detect)(&Probe::default())
        .installs
        .iter()
        .any(|install| install.usable)
}

/// 这台 mac 上找得到 Microsoft Word 吗（别的平台恒否）
pub fn mac_word_present() -> bool {
    cfg!(target_os = "macos") && suite::word_present_on_mac()
}

/// `office to-pdf` 支持的输入扩展名：涵盖 MS 旧格式、OOXML、WPS 与 ODF/RTF 全家族
const TO_PDF_INPUTS: [(&str, Family, bool); 13] = [
    (".doc", Family::Word, false),
    (".docx", Family::Word, false),
    (".wps", Family::Word, true),
    (".rtf", Family::Word, false),
    (".odt", Family::Word, false),
    (".xls", Family::Sheet, false),
    (".xlsx", Family::Sheet, false),
    (".et", Family::Sheet, true),
    (".ods", Family::Sheet, false),
    (".ppt", Family::Show, false),
    (".pptx", Family::Show, false),
    (".dps", Family::Show, true),
    (".odp", Family::Show, false),
];

/// 按优先级把 Office / WPS 文档导出为 PDF：缺省按 Microsoft Office → WPS → LibreOffice 顺序尝试
pub fn convert_to_pdf(
    input: &str,
    output: &str,
    picks: &[Pick],
    log: Log<'_>,
) -> Result<ConvertResult, String> {
    // OFD 版式文档直接走纯 Rust 矢量渲染转 PDF，零外部阅读器或套件依赖
    if gopath::ext(input).eq_ignore_ascii_case(".ofd")
        && gopath::ext(output).eq_ignore_ascii_case(".pdf")
    {
        let ofd_rep = ofd::convert_ofd(input, output)?;
        log(format!(
            "内置 OFD 矢量引擎完成渲染（共 {} 页）",
            ofd_rep.page_count
        ));
        return Ok(ConvertResult {
            input: ofd_rep.input,
            output: ofd_rep.output,
            engine: None,
            source_format: "ofd".to_string(),
            target_format: "pdf".to_string(),
            size_bytes: ofd_rep.size_bytes,
        });
    }
    let default_picks = [
        Pick {
            engine: MSOFFICE,
            path: None,
        },
        Pick {
            engine: WPS,
            path: None,
        },
        Pick {
            engine: LIBREOFFICE,
            path: None,
        },
    ];
    let effective_picks: &[Pick] = if picks.is_empty() {
        &default_picks
    } else {
        picks
    };
    let request = validate_to_pdf(input, output)?;
    run_picks(input, output, &request, effective_picks, log)
}

/// 按优先级转换：`picks` 里排在前面的先用。没装、这个平台用不了、装了却转失败——都记一条日志换
/// 下一个；整个列表都没转成才报错，挨个说原因。只点名了一个引擎（`--try-*`）时报的就是它的原因。
/// 列表是空的话按缺省的内置引擎走
pub fn convert(
    input: &str,
    output: &str,
    picks: &[Pick],
    log: Log<'_>,
) -> Result<ConvertResult, String> {
    // OOXML 宏/模板变体（docm/dotx/xlsm/xltx/pptm/ppsx/potx 等）直接走纯 Rust ZIP 包清洗
    let in_ext_lower = gopath::ext(input).to_lowercase();
    if ooxml::is_ooxml_variant_ext(&in_ext_lower) {
        let (result, _) = ooxml::normalize_ooxml(input, output, log)?;
        return Ok(result);
    }
    if picks.is_empty() {
        let default = [Pick {
            engine: BUILTIN,
            path: None,
        }];
        return convert(input, output, &default, log);
    }
    let request = validate(input, output)?;
    run_picks(input, output, &request, picks, log)
}

fn run_picks(
    input: &str,
    output: &str,
    request: &Request,
    picks: &[Pick],
    log: Log<'_>,
) -> Result<ConvertResult, String> {
    let mut failures: Vec<String> = Vec::new();
    for (position, pick) in picks.iter().enumerate() {
        let engine = pick.engine;
        // 探测 → 选一份：这一族管用的安装里排最前、能用的那一份
        let probe = Probe {
            family: Some(request.family),
            path: pick.path.as_deref(),
            versions: false,
        };
        let found = (engine.detect)(&probe);
        let attempt = match found.installs.into_iter().find(|install| install.usable) {
            Some(install) => (engine.convert)(&install, input, output, request, log),
            None => Err(unusable(engine, &found.missing)),
        };
        let Err(reason) = attempt else {
            return Ok(finished(input, output, engine.result_name, request));
        };
        let is_last = position + 1 == picks.len();
        if is_last && picks.len() == 1 {
            return Err(reason);
        }
        if !is_last {
            log(format!(
                "跳过 {}（{reason}），按优先级换下一个",
                engine.label
            ));
        }
        failures.push(format!("{}：{reason}", engine.label));
    }
    Err(format!(
        "按优先级试过 {} 个引擎都没转成：{}",
        picks.len(),
        failures.join("；")
    ))
}

/// 引擎一份都用不了时的原因；探测没给说明就笼统地说一句
fn unusable(engine: Engine, missing: &str) -> String {
    if missing.is_empty() {
        format!("{} 这台机器上用不了", engine.label)
    } else {
        missing.to_string()
    }
}

/// 转换成功后的结果：量一下产物的大小
fn finished(
    input: &str,
    output: &str,
    engine: Option<&'static str>,
    request: &Request,
) -> ConvertResult {
    let size_bytes = std::fs::metadata(output).map_or(0, |metadata| metadata.len());
    ConvertResult {
        input: input.to_string(),
        output: output.to_string(),
        engine,
        source_format: request.source_format(),
        target_format: request.target_format(),
        size_bytes,
    }
}

/// 校验通过的一次转换请求
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub family: Family,
    /// WPS 别名（.wps / .et / .dps）
    pub alias: bool,
    /// 输入扩展名（小写、带点）
    pub input_extension: String,
    /// 输出扩展名（小写、带点）
    pub output_extension: String,
}

impl Request {
    /// 结果里 `source_format` 的值：MS 扩展名是族名，WPS 别名是 `族名(别名)`
    pub fn source_format(&self) -> String {
        if self.alias {
            format!(
                "{}({})",
                self.family.core_format(),
                &self.input_extension[1..]
            )
        } else {
            self.family.core_format().to_string()
        }
    }

    /// 结果里 `target_format` 的值（输出扩展名去掉点）
    pub fn target_format(&self) -> String {
        self.output_extension[1..].to_string()
    }
}

/// 旧格式的三个族
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Word,
    Sheet,
    Show,
}

impl Family {
    /// office_oxide 的格式名
    pub fn core_format(self) -> &'static str {
        match self {
            Family::Word => "doc",
            Family::Sheet => "xls",
            Family::Show => "ppt",
        }
    }

    /// 这一族只出的目标扩展名（带点）
    pub fn target_extension(self) -> &'static str {
        match self {
            Family::Word => ".docx",
            Family::Sheet => ".xlsx",
            Family::Show => ".pptx",
        }
    }

    /// 中文叫法（报错里用）
    pub fn label(self) -> &'static str {
        match self {
            Family::Word => "Word 文档",
            Family::Sheet => "Excel 工作簿",
            Family::Show => "PowerPoint 演示",
        }
    }
}

/// `office to-pdf` 校验：目标必须是 `.pdf`，输入覆盖 Word/Excel/PowerPoint/WPS/ODF/RTF 全家族
pub(crate) fn validate_to_pdf(input: &str, output: &str) -> Result<Request, String> {
    let output_extension = gopath::ext(output).to_lowercase();
    if output_extension != ".pdf" {
        return Err(format!("to-pdf 目标扩展名须为 .pdf，收到: {output_extension}"));
    }
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }
    let input_extension = gopath::ext(input).to_lowercase();
    let Some((_, family, alias)) = TO_PDF_INPUTS
        .iter()
        .find(|(ext, _, _)| *ext == input_extension)
    else {
        return Err(format!(
            "输入暂只支持 .doc/.docx/.wps/.rtf/.odt/.xls/.xlsx/.et/.ods/.ppt/.pptx/.dps/.odp，收到: {input_extension}"
        ));
    };
    Ok(Request {
        family: *family,
        alias: *alias,
        input_extension,
        output_extension,
    })
}

/// 四步校验，所有引擎同一个口径（引擎开跑之前）：目标扩展名 → 族匹配（按扩展名）→ 输入存在 → 输入扩展名
pub(crate) fn validate(input: &str, output: &str) -> Result<Request, String> {
    let output_extension = gopath::ext(output).to_lowercase();
    let Some(family) = target_family(&output_extension) else {
        return Err(format!(
            "目标暂只支持 .docx/.xlsx/.pptx，收到: {output_extension}"
        ));
    };
    let input_extension = gopath::ext(input).to_lowercase();
    let legacy = lookup(&input_extension);
    if let Some((input_family, _)) = legacy
        && input_family != family
    {
        return Err(format!(
            "跨族转换不支持：{input_extension} → {output_extension}（{} 族只出 {}）",
            input_family.core_format(),
            input_family.target_extension()
        ));
    }
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }
    let Some((_, alias)) = legacy else {
        return Err(format!(
            "输入暂只支持 .doc/.wps/.xls/.et/.ppt/.dps，收到: {input_extension}"
        ));
    };
    Ok(Request {
        family,
        alias,
        input_extension,
        output_extension,
    })
}

/// 输入扩展名在矩阵里的那条
fn lookup(input_extension: &str) -> Option<(Family, bool)> {
    LEGACY_INPUTS
        .iter()
        .find(|(extension, _, _)| *extension == input_extension)
        .map(|(_, family, alias)| (*family, *alias))
}

/// 目标扩展名对应的族
fn target_family(output_extension: &str) -> Option<Family> {
    LEGACY_INPUTS
        .iter()
        .find(|(_, family, _)| family.target_extension() == output_extension)
        .map(|(_, family, _)| *family)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用完即删的临时目录，里面放着一个空的 `a.doc`
    struct Fixture(std::path::PathBuf);

    impl Fixture {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("zpack-office-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建临时目录");
            std::fs::write(dir.join("a.doc"), b"not a real document").expect("造样本");
            Self(dir)
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 校验的顺序与文案：目标扩展名 → 族匹配 → 输入存在 → 输入扩展名
    #[test]
    fn validation_order_and_messages() {
        let fixture = Fixture::new("validate");
        let existing = fixture.path("a.doc");
        let missing = fixture.path("missing.doc");

        assert_eq!(
            validate(&existing, "out.pdf"),
            Err("目标暂只支持 .docx/.xlsx/.pptx，收到: .pdf".to_string())
        );
        assert_eq!(
            validate(&missing, "out"),
            Err("目标暂只支持 .docx/.xlsx/.pptx，收到: ".to_string())
        );
        assert_eq!(
            validate(&existing, "OUT.XLSX"),
            Err("跨族转换不支持：.doc → .xlsx（doc 族只出 .docx）".to_string())
        );
        assert_eq!(
            validate(&missing, "out.docx"),
            Err(format!("路径不存在: {missing}"))
        );
        assert_eq!(
            validate(&fixture.path("a.txt"), "out.docx"),
            Err("路径不存在: ".to_string() + &fixture.path("a.txt"))
        );
        std::fs::write(fixture.path("a.txt"), b"text").unwrap();
        assert_eq!(
            validate(&fixture.path("a.txt"), "out.docx"),
            Err("输入暂只支持 .doc/.wps/.xls/.et/.ppt/.dps，收到: .txt".to_string())
        );

        let request = validate(&existing, "out.DOCX").expect("同族通过");
        assert_eq!(request.family, Family::Word);
        assert!(!request.alias);
        assert_eq!(request.source_format(), "doc");
        assert_eq!(request.target_format(), "docx");
    }

    /// 六个输入扩展名各归各的族，WPS 别名记成 `族名(别名)`
    #[test]
    fn matrix_labels() {
        let fixture = Fixture::new("labels");
        for (extension, label) in [
            (".doc", "doc"),
            (".wps", "doc(wps)"),
            (".xls", "xls"),
            (".et", "xls(et)"),
            (".ppt", "ppt"),
            (".dps", "ppt(dps)"),
        ] {
            let input = fixture.path(&format!("sample{extension}"));
            std::fs::write(&input, b"x").unwrap();
            let target = lookup(extension)
                .expect("矩阵里有的扩展名")
                .0
                .target_extension();
            let request = validate(&input, &format!("out{target}")).expect("同族通过");
            assert_eq!(request.source_format(), label);
            assert_eq!(request.target_format(), &target[1..]);
        }
        assert_eq!(lookup(".dot"), None);
        assert_eq!(target_family(".docx"), Some(Family::Word));
        assert_eq!(target_family(".xlsx"), Some(Family::Sheet));
        assert_eq!(target_family(".pptx"), Some(Family::Show));
        assert_eq!(target_family(".doc"), None);
    }

    /// 一个不带路径的点名
    fn plain(engine: Engine) -> Pick {
        Pick { engine, path: None }
    }

    /// `--engine-priority` 的值：四个名字都认、`引擎=路径` 点名一份、大小写不计、空白与空项与重复
    /// 不计；不认识与空列表报错
    #[test]
    fn priority_list_parsing() {
        assert_eq!(
            parse_priority("msoffice,wps,libreoffice,builtin"),
            Ok(vec![
                plain(MSOFFICE),
                plain(WPS),
                plain(LIBREOFFICE),
                plain(BUILTIN)
            ])
        );
        assert_eq!(
            parse_priority(" LibreOffice ,, builtin ,"),
            Ok(vec![plain(LIBREOFFICE), plain(BUILTIN)])
        );
        assert_eq!(
            parse_priority("wps,WPS,wPs"),
            Ok(vec![plain(WPS)]),
            "重复的只留排在前面那个"
        );
        let pinned = Pick {
            engine: LIBREOFFICE,
            path: Some("/opt/LibreOffice 24.8.app".to_string()),
        };
        assert_eq!(
            parse_priority("libreoffice=/opt/LibreOffice 24.8.app, LibreOffice , libreoffice = "),
            Ok(vec![pinned.clone(), plain(LIBREOFFICE)]),
            "点名的一份与不点名的各算一项；等号后面空着当没点名"
        );
        assert_eq!(
            parse_priority("libreoffice=/no/such/dir"),
            Ok(vec![Pick {
                engine: LIBREOFFICE,
                path: Some("/no/such/dir".to_string())
            }])
        );
        assert_eq!(
            parse_priority("word"),
            Err("--engine-priority 里有不认识的引擎：word（可选：builtin、msoffice、wps、libreoffice）".to_string())
        );
        assert_eq!(
            parse_priority("libreoffice=/x,word"),
            Err("--engine-priority 里有不认识的引擎：word（可选：builtin、msoffice、wps、libreoffice）".to_string())
        );
        for empty in ["", "  ", ",", " , "] {
            assert_eq!(
                parse_priority(empty),
                Err("--engine-priority 至少要有一个引擎（可选：builtin、msoffice、wps、libreoffice）".to_string())
            );
        }
        for engine in ENGINES {
            assert_eq!(find_engine(engine.name), Some(engine));
            assert_eq!(find_engine(&engine.name.to_uppercase()), Some(engine));
            assert_eq!(
                engine.result_name,
                (engine.name != "builtin").then_some(engine.name)
            );
        }
        // 名字各不相同（相等按名字比）
        let names: Vec<&str> = ENGINES.iter().map(|engine| engine.name).collect();
        assert_eq!(names, ["builtin", "msoffice", "wps", "libreoffice"]);
        assert_ne!(MSOFFICE, WPS);
    }

    /// 测试用的探测函数：报一份安装（`SOME`）或一份都没有
    fn detect_one(probe: &Probe<'_>) -> Found {
        let install = Install::new(
            "测试引擎",
            probe.path.unwrap_or_default().to_string(),
            Vec::new(),
        );
        Found::one(install)
    }

    /// 测试用的探测函数：一份都没有，原因写死
    fn detect_none(_probe: &Probe<'_>) -> Found {
        Found::none("这台机器上没有这个引擎")
    }

    /// 测试用的转换函数：记一条日志（带上拿到的安装的路径），然后失败
    fn failing(
        install: &Install,
        _input: &str,
        _output: &str,
        _request: &Request,
        log: Log<'_>,
    ) -> Result<(), String> {
        log(format!("调用 failing：{}", install.path));
        Err("装了也转不动".to_string())
    }

    /// 测试用的转换函数：记一条日志，成功
    fn passing(
        install: &Install,
        _input: &str,
        _output: &str,
        _request: &Request,
        log: Log<'_>,
    ) -> Result<(), String> {
        log(format!("调用 passing：{}", install.path));
        Ok(())
    }

    /// 按名字造一个测试引擎：探得到（或探不到）+ 能转（或转不动）
    fn stub(name: &'static str, detected: bool, passing_engine: bool) -> Engine {
        Engine {
            name,
            label: name,
            result_name: (name != "builtin").then_some(name),
            detect: if detected { detect_one } else { detect_none },
            convert: if passing_engine { passing } else { failing },
        }
    }

    /// 跑一遍优先级，日志收进向量
    fn run(
        input: &str,
        output: &str,
        picks: &[Pick],
    ) -> (Result<ConvertResult, String>, Vec<String>) {
        let lines = std::sync::Mutex::new(Vec::new());
        let result = convert(input, output, picks, &|message| {
            lines.lock().expect("日志锁").push(message);
        });
        (result, lines.into_inner().expect("日志锁"))
    }

    /// 优先级调度：前面的用不上就换下一个，结果记的是真转成的那个；只点名一个时报它自己的原因；
    /// 全都没转成挨个说；校验不过时一个引擎都不跑；点名的路径原样交给探测
    #[test]
    fn priority_runner_tries_engines_in_order() {
        let fixture = Fixture::new("priority");
        let existing = fixture.path("a.doc");
        let output = fixture.path("out.docx");

        let (result, logs) = run(
            &existing,
            &output,
            &[
                plain(stub("builtin", true, false)),
                plain(stub("wps", false, false)),
                plain(stub("libreoffice", true, true)),
            ],
        );
        let result = result.expect("排在最后的转成了");
        assert_eq!(result.engine, Some("libreoffice"));
        assert_eq!(
            logs,
            vec![
                "调用 failing：".to_string(),
                "跳过 builtin（装了也转不动），按优先级换下一个".to_string(),
                "跳过 wps（这台机器上没有这个引擎），按优先级换下一个".to_string(),
                "调用 passing：".to_string(),
            ]
        );

        // 排在前面的转成了，后面的不跑、没有日志
        let (result, logs) = run(
            &existing,
            &output,
            &[
                plain(stub("wps", true, true)),
                plain(stub("builtin", true, false)),
            ],
        );
        assert_eq!(result.expect("wps 转成了").engine, Some("wps"));
        assert_eq!(logs, vec!["调用 passing：".to_string()]);

        // 点名的路径原样交给探测，转换函数拿到的就是那一份
        let (result, logs) = run(
            &existing,
            &output,
            &[Pick {
                engine: stub("wps", true, true),
                path: Some("/opt/pointed".to_string()),
            }],
        );
        result.expect("转成了");
        assert_eq!(logs, vec!["调用 passing：/opt/pointed".to_string()]);

        // 只点名一个：报的就是它的原因，没有「换下一个」
        let (result, logs) = run(&existing, &output, &[plain(stub("wps", true, false))]);
        assert_eq!(result, Err("装了也转不动".to_string()));
        assert_eq!(logs, vec!["调用 failing：".to_string()]);
        let (result, logs) = run(&existing, &output, &[plain(stub("wps", false, false))]);
        assert_eq!(result, Err("这台机器上没有这个引擎".to_string()));
        assert!(logs.is_empty(), "探不到就不调转换函数：{logs:?}");

        // 全都没转成：挨个说原因
        let (result, logs) = run(
            &existing,
            &output,
            &[
                plain(stub("wps", false, false)),
                plain(stub("builtin", true, false)),
            ],
        );
        assert_eq!(
            result,
            Err(
                "按优先级试过 2 个引擎都没转成：wps：这台机器上没有这个引擎；builtin：装了也转不动"
                    .to_string()
            )
        );
        assert_eq!(
            logs,
            vec![
                "跳过 wps（这台机器上没有这个引擎），按优先级换下一个".to_string(),
                "调用 failing：".to_string(),
            ],
            "探不到的引擎不调转换函数"
        );

        // 校验不过：一个引擎都不跑
        let (result, logs) = run(
            &fixture.path("missing.doc"),
            &output,
            &[plain(stub("wps", true, true))],
        );
        assert_eq!(
            result,
            Err(format!("路径不存在: {}", fixture.path("missing.doc")))
        );
        assert!(logs.is_empty(), "{logs:?}");

        // 空列表按缺省的内置引擎走：a.doc 是垃圾内容，报的是内置引擎的文案
        let (result, logs) = run(&existing, &output, &[]);
        assert_eq!(
            result,
            Err("无法读取 .doc——文件损坏或非 doc 二进制格式".to_string())
        );
        assert!(logs.is_empty(), "{logs:?}");
    }

    /// 探测的范围：指定一族就只看那一族；`office detect` 四个引擎都探一遍，内置引擎恒有一份能用的
    #[test]
    fn probe_scope_and_detect_all() {
        let all: Vec<Family> = Probe::default().families().collect();
        assert_eq!(all, [Family::Word, Family::Sheet, Family::Show]);
        let only_sheet: Vec<Family> = Probe {
            family: Some(Family::Sheet),
            path: None,
            versions: false,
        }
        .families()
        .collect();
        assert_eq!(only_sheet, [Family::Sheet]);

        let detected = detect_all();
        let names: Vec<&str> = detected.iter().map(|(engine, _)| engine.name).collect();
        assert_eq!(names, ["builtin", "msoffice", "wps", "libreoffice"]);
        let (_, builtin) = &detected[0];
        assert_eq!(builtin.missing, "");
        assert_eq!(builtin.installs.len(), 1);
        assert!(builtin.installs[0].usable);
        assert_eq!(builtin.installs[0].version, office_oxide::VERSION);
        // 每个引擎要么探到安装、要么给出原因，不能两头都没有
        for (engine, found) in &detected {
            assert!(
                !found.installs.is_empty() || !found.missing.is_empty(),
                "{} 既没探到安装也没说原因",
                engine.name
            );
        }
    }
}
