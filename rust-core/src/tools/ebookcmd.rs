//! ebook 的 CLI 面：电子书格式转换（内置纯 Rust TXT/MD/HTML ↔ EPUB，装有 Calibre 时支持 MOBI/AZW3）与探测。

use super::filecmd::absolute;
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::ebook::{self, ConvertOptions};

const USAGE: &str = "用法: ebook convert <输入> <输出.epub|txt|md|html|mobi|azw3> [--title 标题] [--author 作者] [--calibre-path 路径]\n       ebook detect（探测内置支持与本机 Calibre）";

const CONVERT_USAGE: &str = "用法: ebook convert <输入> <输出.epub|txt|md|html|mobi|azw3> [--title 标题] [--author 作者] [--calibre-path 路径]";

/// `zpack ebook <convert | detect> [参数]`
pub fn run_ebook(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "convert" => run_convert(&rest_args, hooks),
        "detect" => run_detect(&rest_args),
        _ => Outcome::error(USAGE),
    }
}

fn run_detect(command_args: &[String]) -> Outcome {
    let calibre_path = args::flag_value(command_args, "--calibre-path");
    let report = ebook::detect(calibre_path.as_deref());
    Outcome::success_json(&report.to_json())
}

fn run_convert(command_args: &[String], hooks: &Hooks) -> Outcome {
    let mut options = ConvertOptions::default();
    let mut positional: Vec<String> = Vec::new();
    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        let arg = command_args[arg_idx].as_str();
        match arg {
            "--title" => match command_args.get(arg_idx + 1) {
                Some(val) => {
                    options.title = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--title 缺少值"),
            },
            "--author" => match command_args.get(arg_idx + 1) {
                Some(val) => {
                    options.author = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--author 缺少值"),
            },
            "--calibre-path" => match command_args.get(arg_idx + 1) {
                Some(val) => {
                    options.calibre_path = Some(val.clone());
                    arg_idx += 1;
                }
                None => return Outcome::error("--calibre-path 缺少值"),
            },
            _ if !arg.starts_with('-') => positional.push(arg.to_string()),
            _ => {}
        }
        arg_idx += 1;
    }
    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(CONVERT_USAGE);
    };
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    let log = |message: String| hooks.logf(message);
    match ebook::convert(&absolute_input, &absolute_output, &options, &log) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(reason) => Outcome::error(reason),
    }
}
