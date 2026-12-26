//! media 命令族的 CLI 面：`cli/media.go` 的移植——转格式、压缩、预设、体检、几何变换、bake。
//!
//! 这些子命令都关了 cobra 的旗标解析：手写扫描——未知旗标静默忽略、`--quiet` 关掉过程日志。
//! 错误文案即对外 `error_info`；键序见 `media::resultjson`。
//!
//! 比 Go 多做对的：失败不删用户已有的输出文件、就地压缩不毁源片、`original_size_bytes` 量的是
//! 操作之前的大小（动机与实测记在 AGENTS.md「Rust 换栈」P4）；源已达标时 `--target-size` 与预设
//! 压缩一样直拷贝（不按目标码率重编出一个更大的文件），点了名要缩放 / 换码才重编、码率封顶在源码率；
//! `--preset` 配 `--codec` 时换码生效（不再静默忽略）。

use super::filecmd::{absolute, missing_path, path_exists, scan_positional_with_flags};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::gopath;
use crate::contract::json::Json;
use crate::media::commands;
use crate::media::model::{ExecResult, Options};
use crate::media::plan::resolve_target_bytes;
use crate::media::preset::{Preset, lookup_preset, preset_count, presets};
use crate::media::resultjson::{MediaResultParts, media_result_json};
use crate::media::toolprocess::ToolRunner;
use crate::media::transform::TransformKind;

const CONVERT_USAGE: &str =
    "用法: media convert <输入> <输出.mp4|mkv|mov|webm|mp3|m4a|flac|opus|wav>";
const COMPRESS_USAGE: &str =
    "用法: media compress <输入> [--output 路径] [--target-size 50%|100MB|cd|dvd]";
const DEFAULT_USAGE: &str = "用法: media convert <输入> <输出.mp4|mkv|webm|mp3|m4a|flac> 或 media compress <输入> [--output 路径] [--target-size 50%|100MB|cd]";
const INFO_USAGE: &str = "用法: media info <媒体文件>";
const BAKE_USAGE: &str =
    "用法: media bake <输入> <输出.mp4|mkv|webm>（把旋转/像素比等显示元数据物理化）";

/// `--screen` 缺值
const SCREEN_MISSING: &str = "--screen 缺少值（2160p/1440p/1080p/720p/480p/360p）";

/// `--codec` 缺值
const CODEC_MISSING: &str = "--codec 缺少值（h264/hevc/vp9/av1）";

/// `zpack media <子命令> [参数]`：`runMedia` 的移植
pub fn run_media(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_first_positional(command_args);
    match subcommand.as_str() {
        "convert" => run_convert(&rest_args, hooks),
        "compress" => run_compress(&rest_args, hooks),
        "preset" => run_preset(&rest_args),
        "info" => run_info(&rest_args),
        "rotate-left" | "rotate-right" | "rotate-180" | "mirror" | "flip" => {
            let kind = TransformKind::parse(&subcommand).expect("上面已按名字分派");
            run_transform(&rest_args, hooks, kind)
        }
        "bake" => run_bake(&rest_args, hooks),
        "screenshot" => super::mediaextras::run_screenshot(&rest_args, hooks),
        "cover" => super::mediaextras::run_cover(&rest_args, hooks),
        "insert-frame" => super::mediaextras::run_insert_frame(&rest_args, hooks),
        "clip" => super::mediaextras::run_clip(&rest_args, hooks),
        "merge" => super::mediaextras::run_merge(&rest_args, hooks),
        "speed" => super::mediaextras::run_speed(&rest_args, hooks),
        "hwaccel" => super::mediaextras::run_hwaccel(&rest_args),
        "gif" => super::mediaextras::run_gif(&rest_args, hooks),
        "crop" => super::mediaextras::run_crop(&rest_args, hooks),
        "delogo" => super::mediaextras::run_delogo(&rest_args, hooks),
        "watermark" => super::mediaextras::run_watermark(&rest_args, hooks),
        "subtitle" => super::mediaextras::run_subtitle(&rest_args, hooks),
        "subtitle-convert" => run_subtitle_convert(&rest_args),
        "hls" => run_hls_merge(&rest_args, hooks),
        "demux" => super::mediaextras::run_demux(&rest_args, hooks),
        "split" => super::mediaextras::run_split(&rest_args, hooks),
        "mux" => super::mediaextras::run_mux(&rest_args, hooks),
        "filter" => super::mediaextras::run_filter(&rest_args, hooks),
        "metadata" => super::mediaextras::run_metadata(&rest_args, hooks),
        _ => Outcome::error(DEFAULT_USAGE),
    }
}

/// 过程日志的出口：`--quiet` 时静默
fn logger(hooks: &Hooks, quiet: bool) -> impl Fn(String) + '_ {
    move |message| {
        if !quiet {
            hooks.logf(message);
        }
    }
}

/// 当前进程就是带引擎的 CLI：引擎靠「拉起自己」跑 ffmpeg 子进程
fn current_runner() -> Result<ToolRunner, Outcome> {
    ToolRunner::current().map_err(Outcome::error)
}

fn is_quiet(boolean_flags_seen: &[&str]) -> bool {
    boolean_flags_seen.contains(&"--quiet")
}

/// `media convert <输入> <输出>`：尽量无损瀑布（remux → 拷视频编音频 → 全编）
fn run_convert(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = scan_positional_with_flags(
        command_args,
        &["--screen", "--codec", "--preset", "--crf", "--hwaccel"],
        &["--quiet", "--two-pass", "--bake"],
        |_, _| Ok(()),
        |flag| {
            Outcome::error(match flag {
                "--screen" => SCREEN_MISSING,
                "--codec" => CODEC_MISSING,
                "--crf" => "--crf 缺少值（0-51，越小画质越高）",
                "--hwaccel" => "--hwaccel 缺少值（auto/off/nvenc/qsv/amf/videotoolbox/mf）",
                _ => "--preset 缺少值（如 youtube；用 media preset 查看全部）",
            })
        },
    );
    let (positional, flags_seen) = match scanned {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if positional.len() != 2 {
        return Outcome::error(CONVERT_USAGE);
    }
    let absolute_input = absolute(&positional[0]);
    let absolute_output = absolute(&positional[1]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    // 本地离线 .m3u8 播放列表自动走 HLS 分片寻址与无损重封装管线
    if crate::media::hls::is_hls_playlist(&absolute_input) {
        let runner = match current_runner() {
            Ok(runner) => runner,
            Err(outcome) => return outcome,
        };
        let log = logger(hooks, is_quiet(&flags_seen));
        return match crate::media::hls::merge_local_hls(&runner, &absolute_input, &absolute_output, &log) {
            Ok(report) => Outcome::success_json(&report.to_json()),
            Err(err) => Outcome::error(err.to_string()),
        };
    }
    let screen = args::flag_value(command_args, "--screen").unwrap_or_default();
    let codec = args::flag_value(command_args, "--codec").unwrap_or_default();
    let preset_id = args::flag_value(command_args, "--preset").unwrap_or_default();
    let hwaccel = args::flag_value(command_args, "--hwaccel").unwrap_or_default();
    let crf = match args::flag_value(command_args, "--crf") {
        Some(text) => match args::parse_int_strict(&text) {
            Some(val) if (0..=51).contains(&val) => Some(val as u8),
            _ => return Outcome::error(format!("--crf 需 0-51 的整数，收到: {text}")),
        },
        None => None,
    };
    let two_pass = flags_seen.contains(&"--two-pass");
    let bake = flags_seen.contains(&"--bake");
    if !preset_id.is_empty() && !screen.is_empty() {
        return Outcome::error("--screen 与 --preset 互斥（预设自带适配框）");
    }
    let original_bytes = file_size(&absolute_input);
    let quiet = is_quiet(&flags_seen);
    let log = logger(hooks, quiet);
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    let (result, applied_preset) = if preset_id.is_empty() {
        (
            commands::convert(
                &runner,
                &absolute_input,
                &absolute_output,
                &Options {
                    screen,
                    codec,
                    crf,
                    two_pass,
                    hwaccel,
                    bake,
                    ..Options::default()
                },
                &log,
            ),
            "",
        )
    } else {
        let Some(found) = lookup_preset(&preset_id) else {
            return Outcome::error(format!("未知预设: {preset_id}（用 media preset 查看全部）"));
        };
        // 预设码率档与 `--codec` 指令并用时以指令为准——码率跟随源 / 公式
        let mut preset: Preset = found.clone();
        preset.video_bitrate = 0;
        (
            commands::convert_preset_with_bake(
                &runner,
                &absolute_input,
                &absolute_output,
                &preset,
                &codec,
                bake,
                &log,
            ),
            preset_id.as_str(),
        )
    };
    match result {
        Ok(result) => Outcome::success_json(&media_result_json(&MediaResultParts {
            input: &absolute_input,
            output: &absolute_output,
            result: &result,
            original_bytes,
            target_bytes: 0,
            preset: applied_preset,
        })),
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// `media subtitle-convert <输入.srt|ass|ssa|vtt|lrc|txt> <输出.srt|ass|ssa|vtt|lrc|txt> [--offset-ms ±毫秒]`
pub(crate) fn run_subtitle_convert(command_args: &[String]) -> Outcome {
    const SUB_CONV_USAGE: &str = "用法: media subtitle-convert <输入.srt|ass|ssa|vtt|lrc|txt> <输出.srt|ass|ssa|vtt|lrc|txt> [--offset-ms <±毫秒>]";
    let mut offset_ms: i64 = 0;
    let mut positional = Vec::new();
    let mut idx = 0usize;
    while idx < command_args.len() {
        let arg = command_args[idx].as_str();
        if arg == "--offset-ms" {
            let Some(val) = command_args.get(idx + 1) else {
                return Outcome::error("--offset-ms 缺少毫秒整数值（如 500 或 -1200）");
            };
            let Some(parsed) = args::parse_int_strict(val) else {
                return Outcome::error(format!("--offset-ms 需为整数毫秒，收到: {val}"));
            };
            offset_ms = parsed;
            idx += 2;
            continue;
        }
        if !arg.starts_with('-') {
            positional.push(arg.to_string());
        }
        idx += 1;
    }
    if positional.len() != 2 {
        return Outcome::error(SUB_CONV_USAGE);
    }
    let abs_in = absolute(&positional[0]);
    let abs_out = absolute(&positional[1]);
    match crate::media::subtitles::convert_subtitle_file(&abs_in, &abs_out, offset_ms) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err),
    }
}

/// `media hls <本地离线.m3u8> <输出.mp4|mkv|ts>`
fn run_hls_merge(command_args: &[String], hooks: &Hooks) -> Outcome {
    const HLS_USAGE: &str = "用法: media hls <本地离线.m3u8> <输出.mp4|mkv|mov|ts> [--quiet]";
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &[],
        &["--quiet"],
        |_, _| Ok(()),
        |_| Outcome::error(HLS_USAGE),
    ) {
        Ok(s) => s,
        Err(out) => return out,
    };
    if positional.len() != 2 {
        return Outcome::error(HLS_USAGE);
    }
    let abs_in = absolute(&positional[0]);
    let abs_out = absolute(&positional[1]);
    if !path_exists(&abs_in) {
        return missing_path(&abs_in);
    }
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    let log = logger(hooks, is_quiet(&flags_seen));
    match crate::media::hls::merge_local_hls(&runner, &abs_in, &abs_out, &log) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => Outcome::error(err.to_string()),
    }
}

/// `media compress <输入> [--output] [--target-size]`：业界主流公式（缺省目标 = 原始 50%）
fn run_compress(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = scan_positional_with_flags(
        command_args,
        &[
            "--screen",
            "--codec",
            "--preset",
            "--target-size",
            "--output",
            "--crf",
            "--hwaccel",
        ],
        &["--quiet", "--two-pass", "--bake"],
        |_, _| Ok(()),
        |flag| {
            Outcome::error(match flag {
                "--screen" => SCREEN_MISSING,
                "--codec" => CODEC_MISSING,
                "--preset" => "--preset 缺少值（如 discord；用 media preset 查看全部）",
                "--target-size" => "--target-size 缺少值（如 50%、100MB、cd）",
                "--crf" => "--crf 缺少值（0-51）",
                "--hwaccel" => "--hwaccel 缺少值（auto/off/nvenc/qsv/amf/videotoolbox/mf）",
                _ => "--output 缺少值",
            })
        },
    );
    let (positional, flags_seen) = match scanned {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if positional.len() != 1 {
        return Outcome::error(COMPRESS_USAGE);
    }
    let absolute_input = absolute(&positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let original_bytes = file_size(&absolute_input);
    let screen = args::flag_value(command_args, "--screen").unwrap_or_default();
    let codec = args::flag_value(command_args, "--codec").unwrap_or_default();
    let preset_id = args::flag_value(command_args, "--preset").unwrap_or_default();
    let hwaccel = args::flag_value(command_args, "--hwaccel").unwrap_or_default();
    let crf = match args::flag_value(command_args, "--crf") {
        Some(text) => match args::parse_int_strict(&text) {
            Some(val) if (0..=51).contains(&val) => Some(val as u8),
            _ => return Outcome::error(format!("--crf 需 0-51 的整数，收到: {text}")),
        },
        None => None,
    };
    let two_pass = flags_seen.contains(&"--two-pass");
    let bake = flags_seen.contains(&"--bake");
    let mut target_size_text = args::flag_value(command_args, "--target-size").unwrap_or_default();

    let mut preset: Option<Preset> = None;
    if !preset_id.is_empty() {
        match lookup_preset(&preset_id) {
            Some(found) => {
                // 预设上限即目标
                if target_size_text.is_empty() && found.max_size_bytes > 0 {
                    target_size_text = found.max_size_bytes.to_string();
                }
                preset = Some(found.clone());
            }
            None => {
                return Outcome::error(format!(
                    "未知预设: {preset_id}（用 media preset 查看全部）"
                ));
            }
        }
    }
    // 缺省目标 = 50%；输出缺省 = 同目录同名 + .mp4
    if target_size_text.is_empty() {
        target_size_text = "50%".to_string();
    }
    let absolute_output = match args::flag_value(command_args, "--output") {
        Some(output_path) => absolute(&output_path),
        None => gopath::join(&[
            &gopath::dir(&absolute_input),
            &format!("{}.mp4", strip_extension(&gopath::base(&absolute_input))),
        ]),
    };
    let quiet = is_quiet(&flags_seen);
    let target_bytes = match resolve_target_bytes(&target_size_text, original_bytes) {
        Ok(bytes) => bytes,
        Err(resolve_err) => return Outcome::error(resolve_err),
    };
    if !preset_id.is_empty() && !screen.is_empty() {
        return Outcome::error("--screen 与 --preset 互斥（预设自带适配框）");
    }
    let log = logger(hooks, quiet);
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    let result = match &preset {
        Some(preset) => commands::compress_preset(
            &runner,
            &absolute_input,
            &absolute_output,
            preset,
            &Options {
                screen,
                codec,
                crf,
                two_pass,
                hwaccel,
                bake,
                ..Options::default()
            },
            &log,
        ),
        None => commands::compress(
            &runner,
            &absolute_input,
            &absolute_output,
            target_bytes,
            &Options {
                screen,
                codec,
                crf,
                two_pass,
                hwaccel,
                bake,
                ..Options::default()
            },
            &log,
        ),
    };
    match result {
        Ok(result) => {
            let parts = MediaResultParts {
                input: &absolute_input,
                output: &absolute_output,
                result: &result,
                original_bytes,
                target_bytes,
                preset: preset_id.as_str(),
            };
            Outcome::success_json(&media_result_json(&parts))
        }
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// `media preset [ID]`：列表 / 详情
fn run_preset(command_args: &[String]) -> Outcome {
    let preset_id = command_args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .cloned()
        .unwrap_or_default();
    if preset_id.is_empty() {
        // 按组分组、组名与组内的 ID 都按字母序——稳定输出
        let mut groups: Vec<&str> = presets()
            .iter()
            .map(|preset| preset.group.as_str())
            .collect();
        groups.sort();
        groups.dedup();
        let group_json: Vec<Json> = groups
            .iter()
            .map(|group| {
                let entries: Vec<Json> = presets()
                    .iter()
                    .filter(|preset| preset.group == *group)
                    .map(entry_json)
                    .collect();
                Json::object(vec![
                    ("group", Json::str(*group)),
                    ("presets", Json::Array(entries)),
                ])
            })
            .collect();
        return Outcome::success_json(&Json::object(vec![
            ("count", Json::Int(preset_count() as i64)),
            ("groups", Json::Array(group_json)),
        ]));
    }
    match lookup_preset(&preset_id) {
        Some(preset) => Outcome::success_json(&Json::object(vec![
            ("id", Json::str(preset.id.clone())),
            ("name", Json::str(preset.name.clone())),
            ("group", Json::str(preset.group.clone())),
            ("container", Json::str(preset.container.clone())),
            ("width", Json::Int(preset.width)),
            ("height", Json::Int(preset.height)),
            ("video_bitrate", Json::Int(preset.video_bitrate)),
            ("audio_bitrate", Json::Int(preset.audio_bitrate)),
            ("max_size_bytes", Json::Int(preset.max_size_bytes)),
            ("note", Json::str(preset.note.clone())),
        ])),
        None => Outcome::error(format!("未知预设: {preset_id}（用 media preset 查看全部）")),
    }
}

fn entry_json(preset: &Preset) -> Json {
    Json::object(vec![
        ("id", Json::str(preset.id.clone())),
        ("name", Json::str(preset.name.clone())),
        ("container", Json::str(preset.container.clone())),
        ("max_size_bytes", Json::Int(preset.max_size_bytes)),
        ("note", Json::str(preset.note.clone())),
    ])
}

/// `media info <媒体文件>`：事实 + 压缩建议
pub(crate) fn run_info(command_args: &[String]) -> Outcome {
    run_info_path(command_args, INFO_USAGE)
}

/// [`run_info`] 的可复用形（`audio info` 换一句用法）
pub(crate) fn run_info_path(command_args: &[String], usage: &str) -> Outcome {
    let positional: Vec<&str> = command_args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .map(String::as_str)
        .collect();
    if positional.len() != 1 {
        return Outcome::error(usage);
    }
    let absolute_input = absolute(positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match commands::info(&runner, &absolute_input) {
        Ok(report) => {
            Outcome::success_json(&crate::media::info::info_json(&absolute_input, &report))
        }
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// `media rotate-left|rotate-right|rotate-180|mirror|flip <输入> <输出> [--bake]`
fn run_transform(command_args: &[String], hooks: &Hooks, kind: TransformKind) -> Outcome {
    let scanned = scan_positional_with_flags(
        command_args,
        &[],
        &["--bake", "--quiet"],
        |_, _| Ok(()),
        |_| Outcome::error(String::new()),
    );
    let (positional, flags_seen) = match scanned {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if positional.len() != 2 {
        return Outcome::error(format!(
            "用法: media {} <输入> <输出.mp4|mkv|webm> [--bake]",
            kind.as_str()
        ));
    }
    let absolute_input = absolute(&positional[0]);
    let absolute_output = absolute(&positional[1]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let original_bytes = file_size(&absolute_input);
    let log = logger(hooks, is_quiet(&flags_seen));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    let force_bake = flags_seen.contains(&"--bake");
    match commands::transform(
        &runner,
        &absolute_input,
        &absolute_output,
        kind,
        force_bake,
        &log,
    ) {
        Ok(result) => simple_result(&absolute_input, &absolute_output, &result, original_bytes),
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// `media bake <输入> <输出>`：显示元数据物理化
fn run_bake(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = scan_positional_with_flags(
        command_args,
        &[],
        &["--quiet"],
        |_, _| Ok(()),
        |_| Outcome::error(String::new()),
    );
    let (positional, flags_seen) = match scanned {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if positional.len() != 2 {
        return Outcome::error(BAKE_USAGE);
    }
    let absolute_input = absolute(&positional[0]);
    let absolute_output = absolute(&positional[1]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let original_bytes = file_size(&absolute_input);
    let log = logger(hooks, is_quiet(&flags_seen));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match commands::bake(&runner, &absolute_input, &absolute_output, &log) {
        Ok(result) => simple_result(&absolute_input, &absolute_output, &result, original_bytes),
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// 不带目标 / 预设的结果载荷（变换与 bake）
fn simple_result(
    absolute_input: &str,
    absolute_output: &str,
    result: &ExecResult,
    original_bytes: i64,
) -> Outcome {
    Outcome::success_json(&media_result_json(&MediaResultParts {
        input: absolute_input,
        output: absolute_output,
        result,
        original_bytes,
        target_bytes: 0,
        preset: "",
    }))
}

/// 文件现在的字节数（量不到按 0）
pub(crate) fn file_size(path: &str) -> i64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len() as i64)
        .unwrap_or(0)
}

/// 去掉最后一个扩展名的文件名（`a.tar.gz` → `a.tar`）
pub(crate) fn strip_extension(file_name: &str) -> &str {
    let extension = gopath::ext(file_name);
    &file_name[..file_name.len() - extension.len()]
}
