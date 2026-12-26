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
const USAGE: &str = "用法: office convert <输入> <输出> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]\n       office to-pdf <输入> <输出.pdf> [--try-msoffice|--try-wps|--try-libreoffice] [--engine-priority <列表>] [--libreoffice-path <路径>]\n       office extract-image <输入> [输出目录] [--min-size 5KB] [--keep-duplicates] [--password PDF密码]\n       office detect（探测本机装了哪些转换引擎）\n全格式矩阵：doc/wps→docx、xls/et→xlsx、ppt/dps→pptx（族匹配强制，跨族拒绝）；to-pdf 支持 Word/Excel/PPT/WPS/ODF 全家族导出 PDF\n.wps/.et/.dps = 现代 WPS 文件（MS 格式同构，魔数识别）；--try-* / --engine-priority = 本机套件后台转换";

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

/// `zpack office <convert | to-pdf | detect | sheet | extract | extract-image | clean | ofd | font> [参数]`
pub fn run_office(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "convert" => run_convert(&rest_args, hooks, false),
        "to-pdf" => run_convert(&rest_args, hooks, true),
        "detect" => Outcome::success_json(&detect_json()),
        "sheet" => run_sheet(&rest_args),
        "extract" => run_extract(&rest_args),
        "extract-image" | "extract-images" | "images" => {
            run_office_images_for("office", &rest_args, hooks)
        }
        "clean" => run_clean(&rest_args, hooks),
        "ofd" => run_ofd(&rest_args),
        "font" => run_font(&rest_args),
        _ => Outcome::error(USAGE),
    }
}

/// `zpack office extract-image` / `zpack pdf extract-image`：提取 Office / PDF 内嵌原图到目录（支持最小体积过滤与去重）
pub(crate) fn run_office_images_for(
    family_cmd: &str,
    command_args: &[String],
    hooks: &Hooks,
) -> Outcome {
    let images_usage = if family_cmd == "pdf" {
        "用法: pdf extract-image <输入.pdf> [输出目录] [--output-dir 目录] [--min-size 5KB] [--min-kb 5] [--keep-duplicates] [--password 密码]"
    } else {
        "用法: office extract-image <输入.pdf|docx|xlsx|pptx|doc|wps|xls|et|ppt|dps|odt|ods|odp|ofd> [输出目录] [--output-dir 目录] [--min-size 5KB] [--min-kb 5] [--keep-duplicates] [--password PDF密码]"
    };
    let mut positional: Vec<String> = Vec::new();
    let mut output_dir_flag = String::new();
    let mut options = office::images::ExtractImagesOptions::default();
    let mut idx = 0usize;
    while idx < command_args.len() {
        let arg = command_args[idx].as_str();
        match arg {
            "--output-dir" | "--output" | "-o" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--output-dir 缺少输出目录路径");
                };
                output_dir_flag = val.clone();
                idx += 2;
            }
            "--min-size" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--min-size 缺少体积值（如 5KB / 10K / 1MB / 4096）");
                };
                match office::images::parse_size_bytes(val) {
                    Ok(bytes) => options.min_size_bytes = bytes,
                    Err(err) => return Outcome::error(err),
                }
                idx += 2;
            }
            "--min-kb" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--min-kb 缺少数值（单位 KiB，如 5 或 10）");
                };
                match val.trim().parse::<f64>() {
                    Ok(kb) if kb.is_finite() && kb >= 0.0 => {
                        options.min_size_bytes = (kb * 1024.0).round() as u64;
                    }
                    _ => {
                        return Outcome::error(format!(
                            "--min-kb 需 ≥ 0 的数值（单位 KB），收到: {val}"
                        ));
                    }
                }
                idx += 2;
            }
            "--password" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--password 缺少值（加密 PDF 的密码）");
                };
                options.password = val.clone();
                idx += 2;
            }
            "--keep-duplicates" => {
                options.keep_duplicates = true;
                idx += 1;
            }
            _ if !arg.starts_with('-') => {
                positional.push(arg.to_string());
                idx += 1;
            }
            _ => {
                idx += 1;
            }
        }
    }

    let (input_path, positional_out) = match positional.as_slice() {
        [single] => (single.as_str(), ""),
        [first, second] if output_dir_flag.is_empty() => (first.as_str(), second.as_str()),
        _ => return Outcome::error(images_usage),
    };
    let abs_in = absolute(input_path);
    let abs_out_dir = if !output_dir_flag.is_empty() {
        absolute(&output_dir_flag)
    } else if !positional_out.is_empty() {
        absolute(positional_out)
    } else {
        let in_path = std::path::Path::new(&abs_in);
        let parent = in_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let stem = in_path
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("document");
        parent
            .join(format!("{stem}-images"))
            .to_string_lossy()
            .into_owned()
    };

    let log = |message: String| hooks.logf(message);
    match office::images::extract_document_images(&abs_in, &abs_out_dir, &options, &log) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

/// `office sheet <输入> <输出> [--sheet <名或序号>] [--no-bom] [--array]`
fn run_sheet(command_args: &[String]) -> Outcome {
    const SHEET_USAGE: &str = "用法: office sheet <输入.xlsx|xls|ods|csv|tsv|json|md|docx|html> <输出.xlsx|ods|csv|tsv|json|md|html> [--sheet <表名或序号>] [--no-bom] [--array]";
    let mut positional = Vec::new();
    let mut options = office::sheet::SheetOptions::default();
    let mut idx = 0usize;
    while idx < command_args.len() {
        let arg = command_args[idx].as_str();
        match arg {
            "--sheet" => match command_args.get(idx + 1) {
                Some(val) if !val.starts_with('-') => {
                    options.sheet_selector = val.clone();
                    idx += 1;
                }
                _ => return Outcome::error("--sheet 需要工作表名称或序号（从 1 开始）"),
            },
            "--no-bom" => options.no_bom = true,
            "--array" => options.json_array = true,
            _ if !arg.starts_with('-') => positional.push(arg.to_string()),
            _ => {}
        }
        idx += 1;
    }
    if positional.len() != 2 {
        return Outcome::error(SHEET_USAGE);
    }
    let abs_in = absolute(&positional[0]);
    let abs_out = absolute(&positional[1]);
    match office::sheet::convert_sheet(&abs_in, &abs_out, &options) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

/// `office extract <输入> <输出.md|txt|html>`
fn run_extract(command_args: &[String]) -> Outcome {
    const EXTRACT_USAGE: &str =
        "用法: office extract <输入.docx|doc|wps|pptx|ppt|dps|odt|odp|xlsx|xls|ods> <输出.md|txt|html>";
    let positional: Vec<&String> = command_args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    if positional.len() != 2 {
        return Outcome::error(EXTRACT_USAGE);
    }
    let abs_in = absolute(positional[0]);
    let abs_out = absolute(positional[1]);
    match office::extract::extract_document(&abs_in, &abs_out) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

/// `office clean <输入.docm|dotx|xlsm|xltx|pptm|ppsx|potx> <输出.docx|xlsx|pptx>`
fn run_clean(command_args: &[String], hooks: &Hooks) -> Outcome {
    const CLEAN_USAGE: &str = "用法: office clean <输入.docm|dotx|dotm|xlsm|xltx|xltm|pptm|ppsx|potx> <输出.docx|xlsx|pptx>";
    let positional: Vec<&String> = command_args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    if positional.len() != 2 {
        return Outcome::error(CLEAN_USAGE);
    }
    let abs_in = absolute(positional[0]);
    let abs_out = absolute(positional[1]);
    let log = |message: String| hooks.logf(message);
    match office::ooxml::normalize_ooxml(&abs_in, &abs_out, &log) {
        Ok((result, macros_removed)) => {
            let mut fields = vec![
                ("input", Json::str(result.input)),
                ("output", Json::str(result.output)),
                ("source_format", Json::str(result.source_format)),
                ("target_format", Json::str(result.target_format)),
                ("macros_removed", Json::Bool(macros_removed)),
                (
                    "size_bytes",
                    Json::Int(i64::try_from(result.size_bytes).unwrap_or(i64::MAX)),
                ),
            ];
            if let Some(engine_name) = result.engine {
                fields.insert(2, ("engine", Json::str(engine_name)));
            }
            Outcome::success_json(&Json::object(fields))
        }
        Err(err) => Outcome::error(err),
    }
}

/// `office ofd <输入.ofd> <输出.pdf|txt>`
fn run_ofd(command_args: &[String]) -> Outcome {
    const OFD_USAGE: &str = "用法: office ofd <输入.ofd> <输出.pdf|txt>";
    let positional: Vec<&String> = command_args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    if positional.len() != 2 {
        return Outcome::error(OFD_USAGE);
    }
    let abs_in = absolute(positional[0]);
    let abs_out = absolute(positional[1]);
    match office::ofd::convert_ofd(&abs_in, &abs_out) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

/// `zpack font` / `zpack office font`：字体格式全向互转（TTF/OTF ↔ WOFF/WOFF2）、TTC/OTC 拆包、子集化+自动 CSS、网页按需分包与信息体检
pub(crate) fn run_font(command_args: &[String]) -> Outcome {
    const FONT_USAGE: &str = "用法: font <输入.ttf|otf|woff|woff2|ttc|otc> <输出.woff2|woff|ttf|otf 或拆包目录> [--quality 0-11]\n  或: font convert <输入> <输出.woff2|woff|ttf|otf> [--quality 0-11]\n  或: font subset <输入> <输出.woff2|woff|ttf|otf> [--text \"文字\"] [--text-file 文件] [--preset digits|ascii|latin|cjk-punct|cjk-common|zh-sc|zh-tc] [--unicode U+0020-007E] [--css [输出.css]] [--family 字体名] [--display swap] [--no-local] [--minify-css] [--no-layout] [--quality 0-11]\n  或: font split <输入> <输出目录> [--chunk-size-kb 70] [--chunk-size 字符数] [--format woff2|woff|ttf|otf] [--naming hash|index] [--css result.css] [--family 字体名] [--display swap] [--no-local] [--no-language-areas] [--no-reduce-min] [--minify-css] [--no-layout] [--quality 0-11]\n  或: font info <输入字体>";

    let first_pos = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &first_pos);
    match first_pos.as_str() {
        "convert" | "unpack" => run_font_convert(&rest_args, FONT_USAGE),
        "subset" => run_font_subset(&rest_args),
        "split" => run_font_split(&rest_args),
        "info" => run_font_info(&rest_args),
        _ => run_font_convert(command_args, FONT_USAGE),
    }
}

fn parse_woff2_quality(raw: &str) -> Result<u32, Outcome> {
    match args::parse_int_strict(raw) {
        Some(val) if (0..=11).contains(&val) => Ok(val as u32),
        _ => Err(Outcome::error(format!(
            "--quality 需 0-11 的整数（WOFF2 Brotli 压缩级别），收到: {raw}"
        ))),
    }
}

fn parse_face_index(raw: &str) -> Result<usize, Outcome> {
    match args::parse_int_strict(raw) {
        Some(val) if val >= 0 => Ok(val as usize),
        _ => Err(Outcome::error(format!(
            "--face 需 ≥ 0 的整数（TTC/OTC 子字体序号，0 起），收到: {raw}"
        ))),
    }
}

fn run_font_convert(command_args: &[String], usage: &str) -> Outcome {
    let mut positional: Vec<String> = Vec::new();
    let mut quality = office::font::DEFAULT_WOFF2_QUALITY;
    let mut face_index: Option<usize> = None;
    let mut idx = 0usize;
    while idx < command_args.len() {
        let arg = command_args[idx].as_str();
        if arg == "--quality" {
            let Some(val) = command_args.get(idx + 1) else {
                return Outcome::error("--quality 缺少值（0-11）");
            };
            quality = match parse_woff2_quality(val) {
                Ok(parsed) => parsed,
                Err(outcome) => return outcome,
            };
            idx += 2;
            continue;
        }
        if arg == "--face" {
            let Some(val) = command_args.get(idx + 1) else {
                return Outcome::error("--face 缺少子字体序号（0 起）");
            };
            face_index = Some(match parse_face_index(val) {
                Ok(parsed) => parsed,
                Err(outcome) => return outcome,
            });
            idx += 2;
            continue;
        }
        if !arg.starts_with('-') {
            positional.push(arg.to_string());
        }
        idx += 1;
    }
    if positional.len() != 2 {
        return Outcome::error(usage);
    }
    let abs_in = absolute(&positional[0]);
    let abs_out = absolute(&positional[1]);
    match office::font::convert_font_with_options(&abs_in, &abs_out, quality, face_index) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

fn run_font_info(command_args: &[String]) -> Outcome {
    const INFO_USAGE: &str = "用法: font info <输入.ttf|otf|woff|woff2|ttc|otc>";
    let positional: Vec<&String> = command_args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    if positional.len() != 1 {
        return Outcome::error(INFO_USAGE);
    }
    let abs_in = absolute(positional[0]);
    match office::font::inspect_font(&abs_in) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

fn run_font_subset(command_args: &[String]) -> Outcome {
    const SUBSET_USAGE: &str = "用法: font subset <输入.ttf|otf|woff|woff2> <输出.woff2|woff|ttf|otf> [--text \"文字\"] [--text-file 文件] [--preset digits|ascii|latin|cjk-punct|cjk-common|zh-sc|zh-tc] [--unicode U+0020-007E] [--css [输出.css]] [--family 字体名] [--display swap] [--no-local] [--minify-css] [--no-layout] [--quality 0-11]";
    let mut positional: Vec<String> = Vec::new();
    let mut options = office::font::FontSubsetOptions::default();
    let mut want_default_css = false;
    let mut idx = 0usize;
    while idx < command_args.len() {
        let arg = command_args[idx].as_str();
        match arg {
            "--text" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--text 缺少值");
                };
                options.texts.push(val.clone());
                idx += 2;
            }
            "--text-file" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--text-file 缺少文件路径");
                };
                options.text_files.push(absolute(val));
                idx += 2;
            }
            "--preset" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error(
                        "--preset 缺少值（digits / ascii / latin / cjk-punct / cjk-common / zh-sc / zh-tc）",
                    );
                };
                options.presets.push(val.clone());
                idx += 2;
            }
            "--unicode" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--unicode 缺少区间（如 U+0020-007E,U+4E00-4E50）");
                };
                options.unicode_ranges.push(val.clone());
                idx += 2;
            }
            "--css" => {
                if let Some(next_val) = command_args.get(idx + 1)
                    && !next_val.starts_with('-')
                    && next_val.to_ascii_lowercase().ends_with(".css")
                {
                    options.css_output = Some(absolute(next_val));
                    idx += 2;
                } else {
                    want_default_css = true;
                    idx += 1;
                }
            }
            "--family" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--family 缺少字体名称");
                };
                options.family = Some(val.clone());
                idx += 2;
            }
            "--display" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error(
                        "--display 缺少值（swap / block / fallback / optional / auto）",
                    );
                };
                options.font_display = val.clone();
                idx += 2;
            }
            "--no-local" => {
                options.include_local = false;
                idx += 1;
            }
            "--minify-css" => {
                options.minify_css = true;
                idx += 1;
            }
            "--no-layout" => {
                options.keep_layout_features = false;
                idx += 1;
            }
            "--face" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--face 缺少子字体序号（0 起）");
                };
                options.face_index = match parse_face_index(val) {
                    Ok(parsed) => parsed,
                    Err(outcome) => return outcome,
                };
                idx += 2;
            }
            "--quality" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--quality 缺少值（0-11）");
                };
                options.woff2_quality = match parse_woff2_quality(val) {
                    Ok(parsed) => parsed,
                    Err(outcome) => return outcome,
                };
                idx += 2;
            }
            _ if !arg.starts_with('-') => {
                positional.push(arg.to_string());
                idx += 1;
            }
            _ => {
                idx += 1;
            }
        }
    }
    if positional.len() != 2 {
        return Outcome::error(SUBSET_USAGE);
    }
    let abs_in = absolute(&positional[0]);
    let abs_out = absolute(&positional[1]);
    if want_default_css && options.css_output.is_none() {
        let derived_css = std::path::Path::new(&abs_out).with_extension("css");
        options.css_output = Some(derived_css.to_string_lossy().into_owned());
    }
    match office::font::subset_font(&abs_in, &abs_out, &options) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

fn run_font_split(command_args: &[String]) -> Outcome {
    const SPLIT_USAGE: &str = "用法: font split <输入.ttf|otf|woff|woff2> <输出目录> [--chunk-size-kb 70] [--chunk-size 字符数] [--format woff2|woff|ttf|otf] [--naming hash|index] [--css result.css] [--family 字体名] [--display swap] [--no-local] [--no-language-areas] [--no-reduce-min] [--minify-css] [--no-layout] [--quality 0-11]";
    let mut positional: Vec<String> = Vec::new();
    let mut options = office::font::FontSplitOptions::default();
    let mut idx = 0usize;
    while idx < command_args.len() {
        let arg = command_args[idx].as_str();
        match arg {
            "--chunk-size-kb" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--chunk-size-kb 缺少整数值（8-2048 KiB，默认 70）");
                };
                match args::parse_int_strict(val) {
                    Some(parsed) if (8..=2048).contains(&parsed) => {
                        options.target_chunk_kb = parsed as usize;
                    }
                    _ => {
                        return Outcome::error(format!(
                            "--chunk-size-kb 需 8-2048 的整数（KiB），收到: {val}"
                        ));
                    }
                }
                idx += 2;
            }
            "--chunk-size" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--chunk-size 缺少整数值（每片字符数，16-100000）");
                };
                match args::parse_int_strict(val) {
                    Some(parsed) if (16..=100_000).contains(&parsed) => {
                        options.fixed_chunk_chars = Some(parsed as usize);
                    }
                    _ => {
                        return Outcome::error(format!(
                            "--chunk-size 需 16-100000 的整数，收到: {val}"
                        ));
                    }
                }
                idx += 2;
            }
            "--format" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--format 缺少值（woff2 / woff / ttf / otf）");
                };
                options.format = val.clone();
                idx += 2;
            }
            "--naming" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--naming 缺少值（hash / index）");
                };
                options.naming = match val.trim().to_ascii_lowercase().as_str() {
                    "hash" => office::font::SplitNaming::Hash,
                    "index" => office::font::SplitNaming::Index,
                    other => {
                        return Outcome::error(format!(
                            "--naming 仅支持 hash 或 index，收到: {other}"
                        ));
                    }
                };
                idx += 2;
            }
            "--css" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--css 缺少输出 CSS 文件名");
                };
                options.css_file_name = val.clone();
                idx += 2;
            }
            "--family" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--family 缺少字体名称");
                };
                options.family = Some(val.clone());
                idx += 2;
            }
            "--display" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error(
                        "--display 缺少值（swap / block / fallback / optional / auto）",
                    );
                };
                options.font_display = val.clone();
                idx += 2;
            }
            "--no-local" => {
                options.include_local = false;
                idx += 1;
            }
            "--no-language-areas" => {
                options.language_areas = false;
                idx += 1;
            }
            "--no-reduce-min" => {
                options.reduce_min = false;
                idx += 1;
            }
            "--minify-css" => {
                options.minify_css = true;
                idx += 1;
            }
            "--no-layout" => {
                options.keep_layout_features = false;
                idx += 1;
            }
            "--face" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--face 缺少子字体序号（0 起）");
                };
                options.face_index = match parse_face_index(val) {
                    Ok(parsed) => parsed,
                    Err(outcome) => return outcome,
                };
                idx += 2;
            }
            "--quality" => {
                let Some(val) = command_args.get(idx + 1) else {
                    return Outcome::error("--quality 缺少值（0-11）");
                };
                options.woff2_quality = match parse_woff2_quality(val) {
                    Ok(parsed) => parsed,
                    Err(outcome) => return outcome,
                };
                idx += 2;
            }
            _ if !arg.starts_with('-') => {
                positional.push(arg.to_string());
                idx += 1;
            }
            _ => {
                idx += 1;
            }
        }
    }
    if positional.len() != 2 {
        return Outcome::error(SPLIT_USAGE);
    }
    let abs_in = absolute(&positional[0]);
    let abs_out = absolute(&positional[1]);
    match office::font::split_font_web(&abs_in, &abs_out, &options) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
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
