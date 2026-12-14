//! pdf 的 CLI 面：`cli/pdf.go` 的移植——merge / extract / resize / rotate-left / rotate-right /
//! rotate-180 / info。引擎是 [`crate::pdf`]。
//!
//! 比 Go 多做的：加密的 PDF 带 `--password` 读得进来（Go 读不了要密码的 PDF）；`info --all-pages` 的键序
//! 与不带它时一致、不丢 `text_based`（Go 拼的是 map，键按字母序重排）；`--quiet` 真的安静
//! （Go 的 `pdf info x.pdf --quiet` 照样打元信息那一行）；失败时只清这次调用自己造出来的半成品
//! （Go 无条件删输出：合并一失败，同名的旧文件就没了）；错误文案是中文要点，不是库里的英文 internals。

use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::gopath;
use crate::pdf;

use super::filecmd::{
    absolute, engine_failure, missing_path, path_exists, scan_positional_with_flags, snapshot,
};

/// 没给子命令、或子命令不认识时的用法提示
const USAGE_TEXT: &str = "用法: pdf merge <1.pdf 2.pdf [3.pdf...]> <输出.pdf>\n或: pdf extract <输入.pdf> [--pages 1-3,5,8-] [--output 输出.pdf]\n或: pdf rotate-left|rotate-right|rotate-180 <输入.pdf> [--pages 1-3] [--output 输出.pdf]\n或: pdf info <输入.pdf>";

/// merge 的用法
const MERGE_USAGE_TEXT: &str =
    "用法: pdf merge <1.pdf 2.pdf [3.pdf...]> <输出.pdf>\n参数序即页序；至少 2 个输入";

/// extract 的用法
const EXTRACT_USAGE_TEXT: &str = "用法: pdf extract <输入.pdf> [--pages 1-3,5,8-] [--output 输出.pdf]\n页码 1 起、闭区间、`8-`=到末页；缺省输出=同目录 <名>-extract.pdf";

/// resize 的用法
const RESIZE_USAGE_TEXT: &str = "用法: pdf resize <输入.pdf> --size a4|a4l|letter|210x297mm|595x842 [--pages 1-3] [--force] [--output 输出.pdf]\n图片型 PDF 各页大小不一时统一到目标尺寸（内容按页缩放；横页最佳适配，纸型尾缀 L/P 强制方向）；\n文档型（含文字页）默认拒绝——几何缩放文字非 Word 式重排，确要缩放加 --force；缺省全部页；缺省输出=同目录 <名>-resized.pdf";

/// info 的用法
const INFO_USAGE_TEXT: &str = "用法: pdf info <输入.pdf>";

/// 页码规格旗标（长形态与短形态）
const PAGES_FLAGS: [&str; 2] = ["--pages", "-p"];
/// 输出路径旗标（长形态与短形态）
const OUTPUT_FLAGS: [&str; 2] = ["--output", "-o"];
/// resize 的目标尺寸
const SIZE_FLAG: &str = "--size";
/// resize：文档型 PDF 放行几何缩放（文字等比缩放不重排）
const FORCE_FLAG: &str = "--force";
/// info：附逐页明细
const ALL_PAGES_FLAG: &str = "--all-pages";
/// 加密 PDF 的开箱密码（不给 = 不带密码去读，只设了属主密码的文档照样打得开）
const PASSWORD_FLAG: &str = "--password";
/// `--password` 缺值
const PASSWORD_MISSING_TEXT: &str = "--password 缺少值（加密 PDF 的密码）";
/// 关掉过程日志
const QUIET_FLAG: &str = "--quiet";

/// 一次参数扫描的结果
struct PdfArgs {
    positional: Vec<String>,
    /// `--quiet` 出现过：过程日志一律不发
    quiet: bool,
    /// `--password` 的值；没给是空串
    password: String,
    /// 除 `--quiet` 外出现过的布尔旗标（`--force`、`--all-pages`）
    flags: Vec<String>,
}

/// `pdf` 命令入口：首个位置参数是子命令名，其余交给对应的子命令
pub fn run_pdf(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "merge" => pdf_merge(&rest_args, hooks),
        "extract" => pdf_extract(&rest_args, hooks),
        "resize" => pdf_resize(&rest_args, hooks),
        kind @ ("rotate-left" | "rotate-right" | "rotate-180") => {
            pdf_rotate(kind, &rest_args, hooks)
        }
        "info" => pdf_info(&rest_args, hooks),
        _ => Outcome::error(USAGE_TEXT),
    }
}

// ── 旗标扫描的小件 ──

/// 各子命令共用的扫描：`value_flags` 是带值旗标（`take` 接走它们的值），`boolean_flags` 是不带值的旗标；
/// `--password` 与 `--quiet` 每个子命令都认
fn scan_pdf_args(
    command_args: &[String],
    value_flags: &[&str],
    boolean_flags: &[&str],
    mut take: impl FnMut(&str, &str) -> Result<(), Outcome>,
    missing: impl FnMut(&str) -> Outcome,
) -> Result<PdfArgs, Outcome> {
    let mut password = String::new();
    let mut all_value_flags = Vec::with_capacity(value_flags.len() + 1);
    all_value_flags.extend_from_slice(value_flags);
    all_value_flags.push(PASSWORD_FLAG);
    let mut all_boolean_flags = Vec::with_capacity(boolean_flags.len() + 1);
    all_boolean_flags.extend_from_slice(boolean_flags);
    all_boolean_flags.push(QUIET_FLAG);
    let (positional, flags_seen) = scan_positional_with_flags(
        command_args,
        &all_value_flags,
        &all_boolean_flags,
        |flag, value| {
            if flag == PASSWORD_FLAG {
                password = value.to_string();
                return Ok(());
            }
            take(flag, value)
        },
        missing,
    )?;
    let quiet = flags_seen.contains(&QUIET_FLAG);
    let flags = flags_seen
        .iter()
        .filter(|flag| **flag != QUIET_FLAG)
        .map(|flag| flag.to_string())
        .collect();
    Ok(PdfArgs {
        positional,
        quiet,
        password,
        flags,
    })
}

/// 旗标缺值的文案：页码旗标用各子命令自己的那句，其余是通用句
fn missing_flag_outcome(flag: &str, pages_missing_text: &'static str) -> Outcome {
    Outcome::error(match flag {
        PASSWORD_FLAG => PASSWORD_MISSING_TEXT,
        SIZE_FLAG => "--size 缺少值（纸型 a4/letter 或 210x297mm / 595x842）",
        flag if OUTPUT_FLAGS.contains(&flag) => "--output 缺少值（输出 PDF 路径）",
        _ => pages_missing_text,
    })
}

/// 引擎的过程日志出口：`--quiet` 时一个字都不发
fn logger(hooks: &Hooks, quiet: bool) -> impl Fn(String) + '_ {
    move |message: String| {
        if !quiet {
            hooks.logf(message);
        }
    }
}

/// 没给 `--output` 时的缺省产物：输入去掉扩展名，接上后缀
fn default_output(absolute_input: &str, suffix: &str, output_path: &str) -> String {
    if !output_path.is_empty() {
        return output_path.to_string();
    }
    let stem = absolute_input
        .strip_suffix(gopath::ext(absolute_input))
        .unwrap_or(absolute_input);
    format!("{stem}{suffix}")
}

// ── merge ──

/// 合并：末位位置参数是输出（同 image merge 的惯例），参数序即页序
fn pdf_merge(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan_pdf_args(
        command_args,
        &[],
        &[],
        |_, _| Ok(()),
        |flag| missing_flag_outcome(flag, ""),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    // 至少 2 个输入 + 1 个输出
    if scanned.positional.len() < 3 {
        return Outcome::error(MERGE_USAGE_TEXT);
    }
    let output_path = scanned.positional[scanned.positional.len() - 1].as_str();
    let inputs = &scanned.positional[..scanned.positional.len() - 1];
    let absolute_inputs: Vec<String> = inputs.iter().map(|input| absolute(input)).collect();
    for absolute_input in &absolute_inputs {
        if !path_exists(absolute_input) {
            return Outcome::error(format!("PDF 不存在：{absolute_input}"));
        }
    }
    let absolute_output = absolute(output_path);
    let before = snapshot(&absolute_output);
    let log = logger(hooks, scanned.quiet);
    match pdf::merge::merge(&absolute_inputs, &absolute_output, &scanned.password, &log) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── extract ──

/// extract 的页码旗标缺值
const EXTRACT_PAGES_MISSING_TEXT: &str = "--pages 缺少值（如 1-3,5,8-）";

/// 提取页：`--pages` 必填；`--output` 缺省是同目录的 `<名>-extract.pdf`
fn pdf_extract(command_args: &[String], hooks: &Hooks) -> Outcome {
    let mut pages_spec = String::new();
    let mut output_path = String::new();
    let scanned = match scan_pdf_args(
        command_args,
        &[
            PAGES_FLAGS[0],
            PAGES_FLAGS[1],
            OUTPUT_FLAGS[0],
            OUTPUT_FLAGS[1],
        ],
        &[],
        |flag, value| {
            if PAGES_FLAGS.contains(&flag) {
                pages_spec = value.to_string();
            } else {
                output_path = value.to_string();
            }
            Ok(())
        },
        |flag| missing_flag_outcome(flag, EXTRACT_PAGES_MISSING_TEXT),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path] = scanned.positional.as_slice() else {
        return Outcome::error(EXTRACT_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    if pages_spec.is_empty() {
        return Outcome::error("需要 --pages（如 --pages 1-3,5,8-）——提取全部页请直接拷贝文件");
    }
    let absolute_output = absolute(&default_output(
        &absolute_input,
        "-extract.pdf",
        &output_path,
    ));
    let before = snapshot(&absolute_output);
    let log = logger(hooks, scanned.quiet);
    match pdf::extract(
        &absolute_input,
        &pages_spec,
        &absolute_output,
        &scanned.password,
        &log,
    ) {
        Ok(extracted) => {
            if extracted.removed_links > 0 {
                log(format!(
                    "已摘掉 {} 条目标页不在提取范围内的链接",
                    extracted.removed_links
                ));
            }
            Outcome::success_json(&extracted.report.to_json())
        }
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── resize ──

/// resize 的页码旗标缺值
const RESIZE_PAGES_MISSING_TEXT: &str = "--pages 缺少值（如 1-3——缺省全部页）";

/// 页面尺寸统一：图片型 PDF 各页大小不一 → 统一到纸型 / 自定义尺寸；`--output` 缺省是 `<名>-resized.pdf`
fn pdf_resize(command_args: &[String], hooks: &Hooks) -> Outcome {
    let mut size_spec = String::new();
    let mut pages_spec = String::new();
    let mut output_path = String::new();
    let scanned = match scan_pdf_args(
        command_args,
        &[
            SIZE_FLAG,
            PAGES_FLAGS[0],
            PAGES_FLAGS[1],
            OUTPUT_FLAGS[0],
            OUTPUT_FLAGS[1],
        ],
        &[FORCE_FLAG],
        |flag, value| {
            match flag {
                SIZE_FLAG => size_spec = value.to_string(),
                flag if PAGES_FLAGS.contains(&flag) => pages_spec = value.to_string(),
                _ => output_path = value.to_string(),
            }
            Ok(())
        },
        |flag| missing_flag_outcome(flag, RESIZE_PAGES_MISSING_TEXT),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path] = scanned.positional.as_slice() else {
        return Outcome::error(RESIZE_USAGE_TEXT);
    };
    if size_spec.is_empty() {
        return Outcome::error(RESIZE_USAGE_TEXT);
    }
    let absolute_input = absolute(input_path);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let absolute_output = absolute(&default_output(
        &absolute_input,
        "-resized.pdf",
        &output_path,
    ));
    let force = scanned.flags.iter().any(|flag| flag == FORCE_FLAG);
    let before = snapshot(&absolute_output);
    let log = logger(hooks, scanned.quiet);
    match pdf::resize::resize(
        &absolute_input,
        &size_spec,
        &pages_spec,
        &absolute_output,
        force,
        &scanned.password,
        &log,
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── rotate ──

/// rotate 的页码旗标缺值
const ROTATE_PAGES_MISSING_TEXT: &str = "--pages 缺少值（如 1-3,5——缺省全部页）";

/// rotate 三个方向的用法（方向名嵌在首行）
fn rotate_usage_text(direction: &str) -> String {
    format!(
        "用法: pdf {direction} <输入.pdf> [--pages 1-3] [--output 输出.pdf]\n方向语义同 image/media 家族：left=逆时针90° right=顺时针90°；--pages 缺省全部页；缺省输出=同目录 <名>-rotated.pdf\n（PDF 旋转是 /Rotate 元数据——零损，同视频写矩阵；mirror 不支持：无对应属性且文本会镜像不可读）"
    )
}

/// 旋转：方向就是子命令名（left = 逆时针 90°，right = 顺时针 90°，180）；`--pages` 选页，缺省全部；
/// `--output` 缺省是 `<名>-rotated.pdf`
fn pdf_rotate(direction: &str, command_args: &[String], hooks: &Hooks) -> Outcome {
    let mut pages_spec = String::new();
    let mut output_path = String::new();
    let scanned = match scan_pdf_args(
        command_args,
        &[
            PAGES_FLAGS[0],
            PAGES_FLAGS[1],
            OUTPUT_FLAGS[0],
            OUTPUT_FLAGS[1],
        ],
        &[],
        |flag, value| {
            if PAGES_FLAGS.contains(&flag) {
                pages_spec = value.to_string();
            } else {
                output_path = value.to_string();
            }
            Ok(())
        },
        |flag| missing_flag_outcome(flag, ROTATE_PAGES_MISSING_TEXT),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path] = scanned.positional.as_slice() else {
        return Outcome::error(rotate_usage_text(direction));
    };
    let absolute_input = absolute(input_path);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let absolute_output = absolute(&default_output(
        &absolute_input,
        "-rotated.pdf",
        &output_path,
    ));
    let before = snapshot(&absolute_output);
    let log = logger(hooks, scanned.quiet);
    // 子命令名 → 引擎的方向名（rotate-180 → 180）
    let engine_direction = direction.strip_prefix("rotate-").unwrap_or(direction);
    match pdf::rotate(
        &absolute_input,
        engine_direction,
        &pages_spec,
        &absolute_output,
        &scanned.password,
        &log,
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── info ──

/// 元信息（`--all-pages` 附全页尺寸 + 角度明细——混合尺寸体检）
fn pdf_info(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan_pdf_args(
        command_args,
        &[],
        &[ALL_PAGES_FLAG],
        |_, _| Ok(()),
        |flag| missing_flag_outcome(flag, ""),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path] = scanned.positional.as_slice() else {
        return Outcome::error(INFO_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let log = logger(hooks, scanned.quiet);
    let (report, all_pages) = match pdf::inspect(&absolute_input, &scanned.password, &log) {
        Ok(found) => found,
        Err(engine_err) => return Outcome::error(engine_err.to_string()),
    };
    log(format!(
        "PDF 元信息: {} 页, 首页 {:.1}×{:.1}mm",
        report.page_count, report.width_mm, report.height_mm
    ));
    let with_pages = scanned
        .flags
        .iter()
        .any(|flag| flag == ALL_PAGES_FLAG)
        .then_some(all_pages.as_slice());
    Outcome::success_json(&report.to_json(with_pages))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::testutil::{ScratchDir, argv, error_text, stdout_text};
    use super::*;
    use crate::contract::LogLine;

    /// 跑一条 pdf：过程日志收进向量，返回输出与日志
    fn run_argv(args: &[String]) -> (Outcome, Vec<String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log_lines = Arc::clone(&lines);
        let hooks = Hooks {
            log: Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let outcome = run_pdf(args, &hooks);
        (outcome, lines.lock().expect("日志锁").clone())
    }

    fn run(args: &[&str]) -> (Outcome, Vec<String>) {
        run_argv(&argv(args))
    }

    /// `expected` 是 error_info 的原文；多行文案在信封里是 JSON 转义过的换行
    fn assert_errors(args: &[&str], expected: &str) {
        let (outcome, _) = run(args);
        assert_eq!(
            error_text(&outcome),
            expected.replace('\n', "\\n"),
            "{args:?}"
        );
    }

    /// 造一份文档：每页 300×400，内容流各是一段矩形
    fn write_pdf(dir: &ScratchDir, name: &str, page_count: usize) -> String {
        let object_count = 2 + page_count * 2;
        let mut bodies: Vec<String> = vec!["<< >>".to_string(); object_count];
        let kids: Vec<String> = (0..page_count)
            .map(|page_idx| format!("{} 0 R", 3 + page_idx * 2))
            .collect();
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R >>".to_string();
        bodies[1] = format!(
            "<< /Type /Pages /Kids [{}] /Count {page_count} >>",
            kids.join(" ")
        );
        for page_idx in 0..page_count {
            let page_number = 3 + page_idx * 2;
            let content = format!("0 0 10 {page_idx} re f");
            bodies[page_number - 1] = format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents {} 0 R >>",
                page_number + 1
            );
            bodies[page_number] = format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            );
        }
        let path = dir.path(name);
        std::fs::write(&path, crate::pdf::testutil::serialize(&bodies)).expect("写夹具");
        path
    }

    #[test]
    fn unknown_subcommand_reports_usage() {
        // 没给子命令、认不出、或只有旗标
        for args in [vec![], vec!["nosuch"], vec!["--flag", "x"]] {
            assert_errors(&args, USAGE_TEXT);
        }
    }

    #[test]
    fn info_reports_metadata_and_honors_quiet() {
        let dir = ScratchDir::new("pdf", "info");
        // 路径带空格与中文
        let source = write_pdf(&dir, "三 页.pdf", 3);
        let (outcome, logs) = run(&["info", &source]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        let text = stdout_text(&outcome);
        assert!(text.contains(r#""page_count":3,"width_pt":300,"height_pt":400,"width_mm":105.83333333333334,"height_mm":141.11111111111111,"size_bytes":"#), "{text}");
        assert_eq!(logs, vec!["PDF 元信息: 3 页, 首页 105.8×141.1mm"]);

        // --all-pages：键序不变，后面接逐页明细；没有文字页就不出 text_based
        let (outcome, _) = run(&["info", &source, "--all-pages"]);
        let text = stdout_text(&outcome);
        assert!(
            text.contains(
                r#""width_pt":300,"height_pt":400,"width_mm":105.83333333333334,"height_mm":141.11111111111111,"size_bytes":"#
            ),
            "{text}"
        );
        assert!(
            text.ends_with(
                r#""pages":[{"page":1,"width_pt":300,"height_pt":400},{"page":2,"width_pt":300,"height_pt":400},{"page":3,"width_pt":300,"height_pt":400}]}}"#
            ),
            "{text}"
        );
        assert!(!text.contains("text_based"), "{text}");

        // --quiet：过程日志一个字都不发（Go 照样打那一行）
        let (outcome, logs) = run(&["info", &source, "--quiet"]);
        assert_eq!(outcome.exit_code, 0);
        assert!(logs.is_empty(), "{logs:?}");

        assert_errors(&["info"], INFO_USAGE_TEXT);
        assert_errors(&["info", &source, &source], INFO_USAGE_TEXT);
        assert_errors(&["info", "--password"], PASSWORD_MISSING_TEXT);
        let missing = dir.path("missing.pdf");
        assert_errors(&["info", &missing], &format!("路径不存在：{missing}"));
    }

    #[test]
    fn merge_appends_in_argument_order() {
        let dir = ScratchDir::new("pdf", "merge");
        let first = write_pdf(&dir, "a.pdf", 2);
        let second = write_pdf(&dir, "b.pdf", 3);
        let output = dir.path("merged.pdf");
        let (outcome, _) = run(&["merge", &first, &second, &output, "--unknown"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        let text = stdout_text(&outcome);
        assert!(
            text.contains(&format!(
                r#""inputs":["{first}","{second}"],"input_count":2,"page_count":5,"size_bytes":"#
            )),
            "{text}"
        );
        // 产物读得回来：参数序即页序
        let (outcome, _) = run(&["info", &output]);
        assert!(stdout_text(&outcome).contains(r#""page_count":5"#));

        // 至少 2 个输入 + 1 个输出
        assert_errors(&["merge", &first], MERGE_USAGE_TEXT);
        assert_errors(&["merge", &first, &second], MERGE_USAGE_TEXT);
        let missing = dir.path("missing.pdf");
        assert_errors(
            &["merge", &first, &missing, &output],
            &format!("PDF 不存在：{missing}"),
        );
    }

    #[test]
    fn extract_needs_pages_and_names_the_output() {
        let dir = ScratchDir::new("pdf", "extract");
        let source = write_pdf(&dir, "c.pdf", 5);
        assert_errors(
            &["extract", &source],
            "需要 --pages（如 --pages 1-3,5,8-）——提取全部页请直接拷贝文件",
        );
        assert_errors(&["extract", &source, "--pages"], EXTRACT_PAGES_MISSING_TEXT);
        assert_errors(
            &["extract", &source, "-o"],
            "--output 缺少值（输出 PDF 路径）",
        );
        assert_errors(&["extract"], EXTRACT_USAGE_TEXT);

        // 缺省输出名；区间末端超出截至末页（提示走过程日志）
        let (outcome, logs) = run(&["extract", &source, "--pages", "4-10"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        let default_output = dir.path("c-extract.pdf");
        assert!(
            stdout_text(&outcome).contains(&format!(
                r#"{{"input":"{source}","output":"{default_output}","pages_spec":"4-10","pages":[4,5],"source_page_count":5,"size_bytes":"#
            )),
            "{}",
            stdout_text(&outcome)
        );
        assert_eq!(logs, vec!["页码区间 4-10 超出末页，已截至第 5 页（末页）"]);

        // 短旗标；未知旗标静默忽略
        let output = dir.path("ex.pdf");
        let (outcome, _) = run(&["extract", &source, "-p", "2,4", "-o", &output, "--unknown"]);
        assert!(
            stdout_text(&outcome).contains(r#""pages":[2,4]"#),
            "{}",
            stdout_text(&outcome)
        );

        // 越界
        let (outcome, _) = run(&["extract", &source, "--pages", "9", "--output", &output]);
        assert!(
            error_text(&outcome).starts_with("页码非法: 9（共 5 页）"),
            "{}",
            stdout_text(&outcome)
        );
    }

    #[test]
    fn resize_needs_size_and_names_the_output() {
        let dir = ScratchDir::new("pdf", "resize");
        let source = write_pdf(&dir, "mixed.pdf", 3);
        assert_errors(&["resize", &source], RESIZE_USAGE_TEXT);
        assert_errors(
            &["resize", &source, "--size"],
            "--size 缺少值（纸型 a4/letter 或 210x297mm / 595x842）",
        );
        assert_errors(
            &["resize", &source, "--size", "a4", "--pages"],
            RESIZE_PAGES_MISSING_TEXT,
        );
        let (outcome, _) = run(&["resize", &source, "--size", "a99"]);
        assert!(
            error_text(&outcome).starts_with("--size 需纸型"),
            "{}",
            stdout_text(&outcome)
        );

        // 缺省输出名
        let (outcome, _) = run(&["resize", &source, "--size", "210x297mm"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        let text = stdout_text(&outcome);
        assert!(
            text.contains(r#""size_spec":"210x297mm","width_pt":595.275590551181,"height_pt":841.8897637795275"#),
            "{text}"
        );
        assert!(
            text.contains(&format!(r#""output":"{}"#, dir.path("mixed-resized.pdf"))),
            "{text}"
        );

        // 选页；--force 照收
        let output = dir.path("p2.pdf");
        let (outcome, _) = run(&[
            "resize", &source, "--size", "a4p", "--pages", "2", "--force", "--output", &output,
        ]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(
            stdout_text(&outcome)
                .contains(r#""pages_spec":"2","pages":[2],"page_count":1,"total_pages":3"#),
            "{}",
            stdout_text(&outcome)
        );
    }

    #[test]
    fn rotate_turns_pages_and_accumulates() {
        let dir = ScratchDir::new("pdf", "rotate");
        let source = write_pdf(&dir, "c.pdf", 5);
        let (outcome, _) = run(&["rotate-right", &source]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(
            stdout_text(&outcome).contains(
                r#""direction":"right","pages":[1,2,3,4,5],"page_count":5,"total_pages":5"#
            ),
            "{}",
            stdout_text(&outcome)
        );
        let rotated = dir.path("c-rotated.pdf");
        let (outcome, _) = run(&["info", &rotated]);
        assert!(
            stdout_text(&outcome).contains(r#""rotation":90"#),
            "{}",
            stdout_text(&outcome)
        );

        // 再转一次是累加：90 + 90 = 180
        let twice = dir.path("twice.pdf");
        let (outcome, _) = run(&["rotate-right", &rotated, "--output", &twice]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        let (outcome, _) = run(&["info", &twice]);
        assert!(
            stdout_text(&outcome).contains(r#""rotation":180"#),
            "{}",
            stdout_text(&outcome)
        );

        // 选页：只转第 2 页；短旗标
        let second_only = dir.path("p2.pdf");
        let (outcome, _) = run(&["rotate-left", &source, "-p", "2", "-o", &second_only]);
        assert!(
            stdout_text(&outcome).contains(
                r#""direction":"left","pages_spec":"2","pages":[2],"page_count":1,"total_pages":5"#
            ),
            "{}",
            stdout_text(&outcome)
        );
        let (outcome, _) = run(&["info", &second_only, "--all-pages"]);
        let text = stdout_text(&outcome);
        // 首页没转（不出 rotation），第 2 页是 270
        assert!(text.contains(r#"{"page":1,"width_pt":300,"height_pt":400},{"page":2,"width_pt":400,"height_pt":300,"rotation":270}"#), "{text}");

        assert_errors(&["rotate-180"], &rotate_usage_text("rotate-180"));
        assert_errors(
            &["rotate-left", &source, "--pages"],
            ROTATE_PAGES_MISSING_TEXT,
        );
    }

    /// 失败不伤用户已有的文件（Go 在这几处都会把输出删掉）
    #[test]
    fn failed_commands_keep_existing_files() {
        let dir = ScratchDir::new("pdf", "keep");
        let source = write_pdf(&dir, "a.pdf", 2);
        let broken = dir.path("broken.pdf");
        std::fs::write(&broken, b"not a pdf at all").expect("写坏文件");
        let output = dir.path("out.pdf");
        std::fs::write(&output, b"previous content").expect("预置旧文件");

        for args in [
            argv(&["merge", &source, &broken, &output]),
            argv(&["extract", &broken, "--pages", "1", "--output", &output]),
            argv(&["resize", &broken, "--size", "a4", "--output", &output]),
            argv(&["rotate-180", &broken, "--output", &output]),
        ] {
            let (outcome, _) = run_argv(&args);
            assert_eq!(outcome.exit_code, 1, "{args:?}");
            assert!(
                error_text(&outcome).starts_with("不是 PDF 文件"),
                "{args:?}"
            );
            assert_eq!(
                std::fs::read(&output).expect("旧文件"),
                b"previous content",
                "{args:?}"
            );
        }
        // 没造出来的新文件不留
        let fresh = dir.path("fresh.pdf");
        let (outcome, _) = run(&["extract", &broken, "--pages", "1", "--output", &fresh]);
        assert_eq!(outcome.exit_code, 1);
        assert!(std::fs::metadata(&fresh).is_err());
    }
}
