//! office 命令的 CLI 面：旧格式 Office 文档转 OOXML。
//!
//! 命令关了 cobra 的旗标解析：手写扫描——未知旗标静默忽略、也不吃后面的值（`--foo bar` 里的 `bar`
//! 算位置参数）；`--help` 恒可用由契约层处理。错误文案即对外 `error_info`；
//! 键序见 [`result_json`]。
//!
//! - `office convert <输入> <输出>`：引擎怎么选——缺省内置；`--try-*` 点名本机的一个套件（各家效果
//!   不同，用户自己挑）；`--engine-priority` 给一份先后顺序，装了哪个用哪个、没装或转不动换下一个
//!   （每一项可以写 `引擎=路径` 点名其中一份安装；给了多次以最后一次为准）
//! - `office detect`：把本机装了哪些引擎、各在哪、什么版本出成 JSON（GUI 拿它画「装了什么」）

use super::filecmd::absolute;
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::json::Json;
use crate::office::{self, ConvertResult, Engine, Pick};

/// `zpack office` 后面跟的不是已知子命令时的用法
const USAGE: &str = "用法: office convert <输入> <输出> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]\n       office to-pdf <输入> <输出.pdf> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]\n       office detect（探测本机装了哪些转换引擎）\n全格式矩阵：doc/wps→docx、xls/et→xlsx、ppt/dps→pptx（族匹配强制，跨族拒绝）；to-pdf 支持 Word/Excel/PPT/WPS/ODF 全家族导出 PDF\n.wps/.et/.dps = 现代 WPS 文件（MS 格式同构，魔数识别）；--try-* / --engine-priority = 本机套件后台转换";

/// `office to-pdf` 的位置参数不是两个时的用法
const TO_PDF_USAGE: &str = "用法: office to-pdf <输入> <输出.pdf> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]";

/// `office convert` 的位置参数不是两个时的用法
const CONVERT_USAGE: &str = "用法: office convert <输入> <输出> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]\n--try-* = 探测本机已装套件，隐藏后台进程转换（三旗标互斥）\n--engine-priority = 引擎优先级，逗号分隔（builtin、msoffice、wps、libreoffice，可写「引擎=路径」点名一份安装）：排前面的先用，没装或转不动换下一个\n--libreoffice-path = 显式指路 LibreOffice（根目录或 soffice.exe 均可；便携版/自定义安装位场景）\noffice detect = 列出本机装了哪些引擎、各在哪、什么版本";

/// `--libreoffice-path` 后面没有跟路径
const LIBREOFFICE_PATH_MISSING: &str =
    "--libreoffice-path 需要一个路径参数（LibreOffice 根目录或 soffice.exe 全路径均可）";

/// 点了不止一个 `--try-*`
const TRY_FLAGS_EXCLUSIVE: &str =
    "--try-msoffice / --try-wps / --try-libreoffice 三旗标互斥（一次选一个引擎）";

/// `--engine-priority` 后面没有跟列表
const ENGINE_PRIORITY_MISSING: &str =
    "--engine-priority 需要一个列表参数（逗号分隔，可选：builtin、msoffice、wps、libreoffice）";

/// 既给了优先级列表、又点了 `--try-*`
const ENGINE_PRIORITY_EXCLUSIVE: &str = "--engine-priority 与 --try-msoffice / --try-wps / --try-libreoffice 不能同时给（--try-msoffice 即 --engine-priority msoffice）";

/// `zpack office <convert | to-pdf | detect> [参数]`
pub fn run_office(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "convert" => run_convert(&rest_args, hooks, false),
        "to-pdf" => run_convert(&rest_args, hooks, true),
        "detect" => Outcome::success_json(&detect_json()),
        _ => Outcome::error(USAGE),
    }
}

/// `office convert` / `office to-pdf` 共用参数解析与执行
fn run_convert(command_args: &[String], hooks: &Hooks, to_pdf: bool) -> Outcome {
    let mut try_engine: Option<Engine> = None;
    let mut try_flags = 0;
    let mut positional: Vec<String> = Vec::new();
    let mut libreoffice_path: Option<String> = None;
    let mut priority: Option<Vec<Pick>> = None;
    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        let arg = command_args[arg_idx].as_str();
        match arg {
            "--try-msoffice" | "--try-wps" | "--try-libreoffice" => {
                try_flags += 1;
                try_engine = Some(match arg {
                    "--try-msoffice" => office::MSOFFICE,
                    "--try-wps" => office::WPS,
                    _ => office::LIBREOFFICE,
                });
            }
            // 显式指路 LibreOffice：紧跟在后面的才是值（以 `-` 开头的不算），优先于环境变量
            "--libreoffice-path" => match command_args.get(arg_idx + 1) {
                Some(value) if !value.starts_with('-') => {
                    libreoffice_path = Some(value.clone());
                    arg_idx += 1;
                }
                _ => return Outcome::error(LIBREOFFICE_PATH_MISSING),
            },
            // 引擎优先级：紧跟在后面的是逗号分隔的列表
            "--engine-priority" => match command_args.get(arg_idx + 1) {
                Some(value) if !value.starts_with('-') => {
                    match office::parse_priority(value) {
                        Ok(picks) => priority = Some(picks),
                        Err(reason) => return Outcome::error(reason),
                    }
                    arg_idx += 1;
                }
                _ => return Outcome::error(ENGINE_PRIORITY_MISSING),
            },
            _ if !arg.starts_with('-') => positional.push(arg.to_string()),
            _ => {}
        }
        arg_idx += 1;
    }
    if try_flags > 1 {
        return Outcome::error(TRY_FLAGS_EXCLUSIVE);
    }
    if try_engine.is_some() && priority.is_some() {
        return Outcome::error(ENGINE_PRIORITY_EXCLUSIVE);
    }
    if positional.len() != 2 {
        return Outcome::error(if to_pdf { TO_PDF_USAGE } else { CONVERT_USAGE });
    }
    let mut picks = priority.unwrap_or_else(|| {
        if to_pdf {
            match try_engine {
                Some(engine) => vec![Pick { engine, path: None }],
                None => Vec::new(),
            }
        } else {
            vec![Pick {
                engine: try_engine.unwrap_or(office::BUILTIN),
                path: None,
            }]
        }
    });
    // `--libreoffice-path` 是给 LibreOffice 引擎点的名：列表里没自带路径的 LibreOffice 都用它
    if let Some(pointed) = libreoffice_path {
        if picks.is_empty() && to_pdf {
            picks.push(Pick {
                engine: office::LIBREOFFICE,
                path: Some(pointed),
            });
        } else {
            for pick in &mut picks {
                if pick.engine == office::LIBREOFFICE && pick.path.is_none() {
                    pick.path = Some(pointed.clone());
                }
            }
        }
    }
    let absolute_input = absolute(&positional[0]);
    let absolute_output = absolute(&positional[1]);
    let log = |message: String| hooks.logf(message);
    let result = if to_pdf {
        office::convert_to_pdf(&absolute_input, &absolute_output, &picks, &log)
    } else {
        office::convert(&absolute_input, &absolute_output, &picks, &log)
    };
    match result {
        Ok(result) => Outcome::success_json(&result_json(&result)),
        Err(reason) => Outcome::error(reason),
    }
}

/// 成功信封的 data 载荷：内置引擎没有 `engine` 字段
fn result_json(result: &ConvertResult) -> Json {
    let mut fields = vec![
        ("input", Json::str(result.input.clone())),
        ("output", Json::str(result.output.clone())),
    ];
    if let Some(engine) = result.engine {
        fields.push(("engine", Json::str(engine)));
    }
    fields.push(("source_format", Json::str(result.source_format.clone())));
    fields.push(("target_format", Json::str(result.target_format.clone())));
    fields.push((
        "size_bytes",
        Json::Int(i64::try_from(result.size_bytes).unwrap_or(i64::MAX)),
    ));
    Json::object(fields)
}

/// `office detect` 的 data 载荷：四个引擎各一行——装了哪几份（叫什么、在哪、什么版本、管哪一族、
/// 能不能用），没装或用不了的原因。空的字段不出
fn detect_json() -> Json {
    let engines: Vec<Json> = office::detect_all()
        .into_iter()
        .map(|(engine, found)| engine_row(engine, &found))
        .collect();
    Json::object(vec![("engines", Json::Array(engines))])
}

/// 一个引擎那一行
fn engine_row(engine: Engine, found: &office::Found) -> Json {
    let installs: Vec<Json> = found
        .installs
        .iter()
        .map(|install| {
            let mut fields = vec![("label", Json::str(install.label.clone()))];
            if !install.version.is_empty() {
                fields.push(("version", Json::str(install.version.clone())));
            }
            if !install.path.is_empty() {
                fields.push(("path", Json::str(install.path.clone())));
            }
            if let Some(family) = install.family {
                fields.push(("family", Json::str(family.core_format())));
            }
            fields.push(("usable", Json::Bool(install.usable)));
            if !install.note.is_empty() {
                fields.push(("note", Json::str(install.note.clone())));
            }
            Json::object(fields)
        })
        .collect();
    let mut fields = vec![
        ("engine", Json::str(engine.name)),
        ("label", Json::str(engine.label)),
        ("installs", Json::Array(installs)),
    ];
    if !found.missing.is_empty() {
        fields.push(("note", Json::str(found.missing.clone())));
    }
    Json::object(fields)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::testutil::{argv, error_text};
    use super::*;
    use crate::contract::LogLine;
    use crate::office::{ENGINES, LIBREOFFICE};

    /// 跑一条 office（参数是 `office` 之后的）：过程日志收进向量，返回输出与日志
    fn run(args: &[&str]) -> (Outcome, Vec<String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log_lines = Arc::clone(&lines);
        let hooks = Hooks {
            log: Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let outcome = run_office(&argv(args), &hooks);
        (outcome, lines.lock().expect("日志锁").clone())
    }

    /// 多行文案在信封里是 JSON 转义过的换行
    fn escaped(text: &str) -> String {
        text.replace('\n', "\\n")
    }

    /// 没跟已知子命令、位置参数不是两个、旗标互斥、`--libreoffice-path` 缺值
    #[test]
    fn usage_errors() {
        let cases: [&[&str]; 3] = [&[], &["foo"], &["--try-wps"]];
        for args in cases {
            let (outcome, _) = run(args);
            assert_eq!(error_text(&outcome), escaped(USAGE), "{args:?}");
        }
        let cases: [&[&str]; 3] = [
            &["convert"],
            &["convert", "a.doc"],
            &["convert", "a.doc", "b.docx", "c.docx"],
        ];
        for args in cases {
            let (outcome, _) = run(args);
            assert_eq!(error_text(&outcome), escaped(CONVERT_USAGE), "{args:?}");
        }
        // 未知旗标不吃后面的值：bar.docx 是第二个位置参数
        let (outcome, _) = run(&["convert", "a.doc", "--foo", "bar.docx"]);
        assert!(
            error_text(&outcome).starts_with("路径不存在: "),
            "{}",
            error_text(&outcome)
        );
        // --libreoffice-path 的值不是位置参数
        let (outcome, _) = run(&["convert", "a.doc", "b.docx", "--libreoffice-path", "/x"]);
        assert!(
            error_text(&outcome).starts_with("路径不存在: "),
            "{}",
            error_text(&outcome)
        );

        let (outcome, _) = run(&[
            "convert",
            "a.doc",
            "b.docx",
            "--try-wps",
            "--try-libreoffice",
        ]);
        assert_eq!(error_text(&outcome), TRY_FLAGS_EXCLUSIVE);
        let (outcome, _) = run(&["convert", "a.doc", "b.docx", "--libreoffice-path"]);
        assert_eq!(error_text(&outcome), LIBREOFFICE_PATH_MISSING);
        let (outcome, _) = run(&[
            "convert",
            "a.doc",
            "b.docx",
            "--libreoffice-path",
            "--try-wps",
        ]);
        assert_eq!(error_text(&outcome), LIBREOFFICE_PATH_MISSING);
    }

    /// `--engine-priority`：缺值、空列表、不认识的名字、与 `--try-*` 互斥；它的值不是位置参数；
    /// 校验不过时引擎一个都不跑（没有「换下一个」的日志）
    #[test]
    fn engine_priority_face() {
        let cases: [(&[&str], &str); 4] = [
            (
                &["convert", "a.doc", "b.docx", "--engine-priority"],
                ENGINE_PRIORITY_MISSING,
            ),
            (
                &["convert", "a.doc", "b.docx", "--engine-priority", " , "],
                "--engine-priority 至少要有一个引擎（可选：builtin、msoffice、wps、libreoffice）",
            ),
            (
                &[
                    "convert",
                    "a.doc",
                    "b.docx",
                    "--engine-priority",
                    "msoffice,word",
                ],
                "--engine-priority 里有不认识的引擎：word（可选：builtin、msoffice、wps、libreoffice）",
            ),
            (
                &[
                    "convert",
                    "a.doc",
                    "b.docx",
                    "--engine-priority",
                    "builtin",
                    "--try-wps",
                ],
                ENGINE_PRIORITY_EXCLUSIVE,
            ),
        ];
        for (args, expected) in cases {
            let (outcome, _) = run(args);
            assert_eq!(error_text(&outcome), expected, "{args:?}");
        }
        // 两个都合法时也互斥；旗标出现的先后无关
        let (outcome, _) = run(&[
            "convert",
            "a.doc",
            "b.docx",
            "--try-msoffice",
            "--engine-priority",
            "libreoffice",
        ]);
        assert_eq!(error_text(&outcome), ENGINE_PRIORITY_EXCLUSIVE);

        // 列表的值不是位置参数
        let (outcome, _) = run(&[
            "convert",
            "a.doc",
            "b.docx",
            "--engine-priority",
            "libreoffice,builtin",
        ]);
        assert!(
            error_text(&outcome).starts_with("路径不存在: "),
            "{}",
            error_text(&outcome)
        );
        let (outcome, logs) = run(&[
            "convert",
            "a.doc",
            "b.docx",
            "--engine-priority",
            "libreoffice,builtin",
            "--libreoffice-path",
            "/nowhere",
        ]);
        assert!(
            error_text(&outcome).starts_with("路径不存在: "),
            "{}",
            error_text(&outcome)
        );
        assert!(logs.is_empty(), "{logs:?}");
    }

    /// 载荷的键序：内置引擎没有 engine，外部引擎的 engine 排在 output 后面
    #[test]
    fn result_key_order() {
        let mut result = ConvertResult {
            input: "/in/a.doc".to_string(),
            output: "/out/a.docx".to_string(),
            engine: None,
            source_format: "doc".to_string(),
            target_format: "docx".to_string(),
            size_bytes: 2792,
        };
        assert_eq!(
            result_json(&result).encode(),
            r#"{"input":"/in/a.doc","output":"/out/a.docx","source_format":"doc","target_format":"docx","size_bytes":2792}"#
        );
        result.engine = LIBREOFFICE.result_name;
        assert_eq!(
            result_json(&result).encode(),
            r#"{"input":"/in/a.doc","output":"/out/a.docx","engine":"libreoffice","source_format":"doc","target_format":"docx","size_bytes":2792}"#
        );
    }

    /// `office detect`：四个引擎按固定顺序各一行；每一份安装的键序是 label、version、path、family、
    /// usable、note，空的不出；内置引擎恒有一份、带库的版本号
    #[test]
    fn detect_lists_every_engine() {
        let (outcome, _) = run(&["detect"]);
        assert_eq!(outcome.exit_code, 0);
        let stdout = String::from_utf8_lossy(&outcome.stdout).into_owned();
        assert!(stdout.starts_with("{\"is_success\":true,\"data\":{\"engines\":["));
        assert!(stdout.ends_with("]}}\n"));
        for engine in ENGINES {
            let row = format!(
                "{{\"engine\":\"{}\",\"label\":\"{}\",\"installs\":[",
                engine.name, engine.label
            );
            assert!(stdout.contains(&row), "{row}");
        }
        let builtin = format!(
            "{{\"label\":\"内置引擎\",\"version\":\"{}\",\"usable\":true}}",
            office_oxide::VERSION
        );
        assert!(stdout.contains(&builtin), "{stdout}");

        // 一份安装的键序与空字段的省略
        let install = office::Install {
            label: "WPS 文字".to_string(),
            version: "12.1.29182".to_string(),
            path: "/Applications/wpsoffice.app".to_string(),
            family: Some(office::Family::Word),
            usable: false,
            note: "该平台暂无自动化接口".to_string(),
            command: Vec::new(),
            prog_id: "KWPS.Application".to_string(),
            bundle_id: String::new(),
        };
        let found = office::Found {
            installs: vec![
                install.clone(),
                office::Install::new("LibreOffice", String::new(), Vec::new()),
            ],
            missing: String::new(),
        };
        let json = engine_row(LIBREOFFICE, &found).encode();
        assert_eq!(
            json,
            "{\"engine\":\"libreoffice\",\"label\":\"LibreOffice\",\"installs\":[{\"label\":\"WPS 文字\",\"version\":\"12.1.29182\",\"path\":\"/Applications/wpsoffice.app\",\"family\":\"doc\",\"usable\":false,\"note\":\"该平台暂无自动化接口\"},{\"label\":\"LibreOffice\",\"usable\":true}]}"
        );
        let absent = office::Found::none("未检测到");
        assert_eq!(
            engine_row(LIBREOFFICE, &absent).encode(),
            "{\"engine\":\"libreoffice\",\"label\":\"LibreOffice\",\"installs\":[],\"note\":\"未检测到\"}"
        );
    }
}
