//! rename 的 CLI 面：批量文件重命名（预览 `--dry-run`、执行与 `--undo` 撤销）。

use super::filecmd::absolute;
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::rename::{self, CaseMode, DatePlacement, DateSource, NumberPlacement, RenameRules};

const USAGE: &str = "用法: rename <文件...> [--find 查找] [--replace 替换] [--ignore-case] [--prefix 前缀] [--suffix 后缀] [--case lower|upper|title] [--ext 扩展名] [--number prefix|suffix|replace] [--number-start 1] [--number-step 1] [--number-width 3] [--number-sep _] [--base-name 名称] [--date prefix|suffix] [--exif-date] [--dry-run]\n或: rename --undo-pair <原路径>=<新路径> [--undo-pair ...]";

/// `zpack rename <文件...> [规则旗标]`
pub fn run_rename(command_args: &[String], hooks: &Hooks) -> Outcome {
    let mut rules = RenameRules {
        number_start: 1,
        number_step: 1,
        number_width: 3,
        number_sep: "_".to_string(),
        ..RenameRules::default()
    };
    let mut dry_run = false;
    let mut undo_pairs: Vec<(String, String)> = Vec::new();
    let mut positional: Vec<String> = Vec::new();

    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        let arg = command_args[arg_idx].as_str();
        let next = command_args.get(arg_idx + 1);
        match arg {
            "--dry-run" => dry_run = true,
            "--regex" => rules.use_regex = true,
            "--ignore-case" => rules.ignore_case = true,
            "--exif-date" => {
                rules.date_source = DateSource::Exif;
                if rules.date_placement == DatePlacement::None {
                    rules.date_placement = DatePlacement::Suffix;
                }
            }
            "--date-format" => match next {
                Some(val) => {
                    rules.date_format = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--date-format 缺少值（如 YYYYMMDD 或 YYYY-MM-DD）"),
            },
            "--find" => match next {
                Some(val) => {
                    rules.find = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--find 缺少值"),
            },
            "--replace" => match next {
                Some(val) => {
                    rules.replace = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--replace 缺少值"),
            },
            "--prefix" => match next {
                Some(val) => {
                    rules.prefix = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--prefix 缺少值"),
            },
            "--suffix" => match next {
                Some(val) => {
                    rules.suffix = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--suffix 缺少值"),
            },
            "--base-name" => match next {
                Some(val) => {
                    rules.base_name = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--base-name 缺少值"),
            },
            "--ext" => match next {
                Some(val) => {
                    rules.extension = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--ext 缺少值"),
            },
            "--case" => match next {
                Some(val) => {
                    let Some(mode) = CaseMode::parse(val) else {
                        return Outcome::error(format!("--case 需 keep/lower/upper/title，收到: {val}"));
                    };
                    rules.case_mode = mode;
                    arg_idx += 1;
                }
                None => return Outcome::error("--case 缺少值"),
            },
            "--number" => match next {
                Some(val) => {
                    let Some(mode) = NumberPlacement::parse(val) else {
                        return Outcome::error(format!("--number 需 none/prefix/suffix/replace，收到: {val}"));
                    };
                    rules.number_placement = mode;
                    arg_idx += 1;
                }
                None => return Outcome::error("--number 缺少值"),
            },
            "--number-start" | "--seq-start" => match next {
                Some(val) => {
                    match args::parse_int_strict(val) {
                        Some(n) if n >= 0 => {
                            rules.number_start = n as u64;
                            if arg == "--seq-start"
                                && rules.number_placement == NumberPlacement::None
                            {
                                rules.number_placement = NumberPlacement::Suffix;
                            }
                        }
                        _ => return Outcome::error(format!("{arg} 需非负整数，收到: {val}")),
                    }
                    arg_idx += 1;
                }
                None => return Outcome::error(format!("{arg} 缺少值")),
            },
            "--number-step" => match next {
                Some(val) => {
                    match args::parse_int_strict(val) {
                        Some(n) if n > 0 => rules.number_step = n as u64,
                        _ => return Outcome::error(format!("--number-step 需正整数，收到: {val}")),
                    }
                    arg_idx += 1;
                }
                None => return Outcome::error("--number-step 缺少值"),
            },
            "--number-width" | "--seq-pad" => match next {
                Some(val) => {
                    match args::parse_int_strict(val) {
                        Some(n) if (1..=10).contains(&n) => {
                            rules.number_width = n as usize;
                            if arg == "--seq-pad"
                                && rules.number_placement == NumberPlacement::None
                            {
                                rules.number_placement = NumberPlacement::Suffix;
                            }
                        }
                        _ => return Outcome::error(format!("{arg} 需 1-10 的整数，收到: {val}")),
                    }
                    arg_idx += 1;
                }
                None => return Outcome::error(format!("{arg} 缺少值")),
            },
            "--number-sep" => match next {
                Some(val) => {
                    rules.number_sep = val.clone();
                    arg_idx += 1;
                }
                None => return Outcome::error("--number-sep 缺少值"),
            },
            "--date" => match next {
                Some(val) if !val.starts_with('-') => {
                    let Some(mode) = DatePlacement::parse(val) else {
                        return Outcome::error(format!("--date 需 none/prefix/suffix，收到: {val}"));
                    };
                    rules.date_placement = mode;
                    arg_idx += 1;
                }
                _ => {
                    rules.date_placement = DatePlacement::Suffix;
                }
            },
            "--undo-pair" => match next {
                Some(val) => {
                    let Some((from, to)) = val.split_once("=>").or_else(|| val.split_once(":::")) else {
                        return Outcome::error("--undo-pair 格式须为 原路径=>新路径");
                    };
                    undo_pairs.push((absolute(from), absolute(to)));
                    arg_idx += 1;
                }
                None => return Outcome::error("--undo-pair 缺少值"),
            },
            _ if !arg.starts_with('-') => positional.push(absolute(arg)),
            _ => {}
        }
        arg_idx += 1;
    }

    if !undo_pairs.is_empty() {
        hooks.logf(format!("正在撤销 {} 项重命名…", undo_pairs.len()));
        return match rename::undo_pairs(&undo_pairs) {
            Ok(report) => Outcome::success_json(&report.to_json()),
            Err(err) => Outcome::error(err),
        };
    }

    if positional.is_empty() {
        return Outcome::error(USAGE);
    }
    match rename::execute(&positional, &rules, dry_run) {
        Ok(report) => {
            if !dry_run {
                hooks.logf(format!(
                    "批量重命名完成：已改名 {} 项，未变化 {} 项",
                    report.renamed_count, report.unchanged_count
                ));
            }
            Outcome::success_json(&report.to_json())
        }
        Err(err) => Outcome::error(err),
    }
}
