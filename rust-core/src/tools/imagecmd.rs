//! image 的 CLI 面：`cli/image.go` 的移植——十个子命令（new / convert / compress / info / resize /
//! rotate-left / rotate-right / rotate-180 / mirror / flip / merge / livephoto）。引擎是 [`crate::image`]。
//!
//! 比 Go 多做的：失败时只清这次调用自己造出来的半成品——用户原有的文件原样留着（Go 无条件删输出：
//! 就地压缩一失败源文件就没了，`image new` 给错尺寸会删掉同名的旧文件）；`livephoto` 是单层信封
//! （Go 在 data 里又包了一层 is_success / data）；resize 的 `--quality` 给错了报错（Go 悄悄忽略），
//! 物理尺寸换算的过程日志给出按比例那一侧的真实像素数（Go 记 0）；
//! HEIC 家族的 `info` 不靠解码引擎也报得出配对视频的状态。
//!
//! HEIC 家族与 HDR 家族的像素解码走内置 FFmpeg（库不在时报错提示需完整版）。

use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::json::Json;
use crate::image::{self, InfoReport, Priority, ResizeOptions};

use super::filecmd::{
    absolute, engine_failure, missing_path, scan_positional, scan_positional_with_flags, snapshot,
};
use super::trim_space;

/// 没给子命令时的用法提示
const USAGE_TEXT: &str = "用法: image convert <输入> <输出.jpg|png|webp> 或 image compress <输入> [--quality N] 或 image info <输入>";

/// new 的用法
const NEW_USAGE_TEXT: &str = "用法: image new <输出.png> <尺寸> [--color <transparent|色名|#RRGGBB>] [--ppi 300]\n尺寸三形态：像素 800x600 / 物理 55x90mm（--ppi 换算，缺省 300）/ 纸型 a4|a4l|letter（尾缀 L/P 方向）\n缺省透明；jpg 不支持透明需 --color 指定底色";

/// convert 的用法
const CONVERT_USAGE_TEXT: &str =
    "用法: image convert <输入> <输出.jpg|png|webp|bmp|tiff|gif> [--quality N]";

/// compress 的用法
const COMPRESS_USAGE_TEXT: &str = "用法: image compress <输入> [--quality N | --target-size 100KB] [--output 路径]\n--quality 手动定质量（缺省 80）；--target-size 自动压到 ≤ 目标（仅 jpg）+ --priority size-first|size-only|quality-first|quality-only\n  size-first（=size 缺省）=先缩尺寸：质量钉 90 缩像素，到极限再降质兜底\n  size-only=只缩尺寸：质量绝不动，缩到 5% 仍超则报错\n  quality-first（=quality）=先降画质：全尺寸降质到 q50 下限，不够再缩尺寸\n  quality-only=只降画质：分辨率绝不动，画质降到底（q1）仍超则报错；与 --quality 互斥";

/// merge 的用法
const MERGE_USAGE_TEXT: &str = "用法: image merge <图1> <图2> [图3...] [--reference 基准路径] <输出.png|jpg|webp> [--direction vertical|horizontal] [--quality N]\n缺省纵向长图（上下堆叠，宽=基准宽）；--direction horizontal 左右排开（高=基准高）";

/// resize 的用法
const RESIZE_USAGE_TEXT: &str = "用法: image resize <输入> <输出> [--mm 35x45 | --mm-w 55 | --mm-h 45 | --cm 3.5x4.5 | --cm-w 5.5 | --inch-w 3.5 | --width 1920 | --height 1080 | --percent 50 | --max 1920x1080] [--ppi 300] [--quality N]\n物理尺寸族（mm/cm/inch 同构）：WxH 双数值强制拉伸 / -w 只定宽 / -h 只定高（另一侧按比例）；--ppi=像素密度正名（--dpi 惯称别名，语义相同）";

/// info 的用法
const INFO_USAGE_TEXT: &str = "用法: image info <图片文件>";

/// livephoto 的用法
const LIVEPHOTO_USAGE_TEXT: &str = "用法: image livephoto <HEIC 文件> [--output-dir 目录]";

/// crop 的用法
const CROP_USAGE_TEXT: &str =
    "用法: image crop <输入> <输出> --x N --y N --width W --height H [--quality 1-100]";

/// watermark 的用法
const WATERMARK_USAGE_TEXT: &str = "用法: image watermark <输入> <输出> (--image 水印图 | --text 文字) [--position bottom-right|top-left|center|tile|...] [--opacity 70] [--scale 22] [--margin 24] [--quality 1-100]";

/// filter 的用法
const FILTER_USAGE_TEXT: &str = "用法: image filter <输入> <输出> [--grayscale] [--invert] [--sepia] [--brightness -100..100] [--contrast -100..100] [--blur 0..20] [--sharpen 0..10] [--quality 1-100]";

/// 像素密度的取值范围（`--ppi` / `--dpi`）
const PPI_RANGE: (i64, i64) = (1, 2400);

/// 每兆字节（人读体积的后缀换算）
const BYTES_PER_UNIT: i64 = 1024;

/// `image` 命令入口：首个位置参数是子命令名，其余交给对应的子命令
pub fn run_image(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "new" => image_new(&rest_args),
        "convert" => image_convert(&rest_args),
        "compress" => image_compress(&rest_args, hooks),
        "info" => image_info(&rest_args),
        "resize" => image_resize(&rest_args, hooks),
        kind @ ("rotate-left" | "rotate-right" | "rotate-180" | "mirror" | "flip") => {
            image_transform(kind, &rest_args)
        }
        "merge" => image_merge(&rest_args),
        "livephoto" => image_livephoto(&rest_args),
        "crop" => image_crop(&rest_args),
        "watermark" => image_watermark(&rest_args),
        "filter" => image_filter(&rest_args),
        _ => Outcome::error(USAGE_TEXT),
    }
}

/// `--quality` 的值必须是 1-100 的整数
fn parse_quality(value_text: &str, invalid_prefix: &str) -> Result<i64, Outcome> {
    match args::parse_int_strict(value_text) {
        Some(quality) if (1..=100).contains(&quality) => Ok(quality),
        _ => Err(Outcome::error(format!("{invalid_prefix}{value_text}"))),
    }
}

/// `--ppi` / `--dpi` 的值必须是 1-2400 的整数
fn parse_ppi(flag: &str, value_text: &str) -> Result<i64, Outcome> {
    match args::parse_int_strict(value_text) {
        Some(ppi) if (PPI_RANGE.0..=PPI_RANGE.1).contains(&ppi) => Ok(ppi),
        _ => Err(Outcome::error(format!(
            "{flag} 需 1-2400 的整数，收到: {value_text}"
        ))),
    }
}

fn positive_int(value_text: &str, invalid_text: String) -> Result<i64, Outcome> {
    match args::parse_int_strict(value_text) {
        Some(value) if value > 0 => Ok(value),
        _ => Err(Outcome::error(invalid_text)),
    }
}

/// 人读体积（100KB / 2MB / 1GB / 500000 字节）→ 字节数
fn parse_image_byte_size(text: &str) -> Result<i64, String> {
    let mut trimmed = trim_space(text).to_uppercase();
    // KB / MB / GB 优先于 K / M / G，最后是不带倍数的 B
    const UNITS: [(&[&str], i64); 4] = [
        (&["KB", "K"], BYTES_PER_UNIT),
        (&["MB", "M"], BYTES_PER_UNIT * BYTES_PER_UNIT),
        (
            &["GB", "G"],
            BYTES_PER_UNIT * BYTES_PER_UNIT * BYTES_PER_UNIT,
        ),
        (&["B"], 1),
    ];
    let mut multiplier: i64 = 1;
    for (suffixes, unit_bytes) in UNITS {
        let Some(suffix) = suffixes.iter().find(|suffix| trimmed.ends_with(*suffix)) else {
            continue;
        };
        trimmed = trimmed
            .strip_suffix(suffix)
            .unwrap_or(trimmed.as_str())
            .to_string();
        multiplier = unit_bytes;
        break;
    }
    let invalid = || format!("--target-size 需要 >0 的体积（如 100KB、2MB、500000），收到: {text}");
    let value = args::parse_int_strict(&trim_space(&trimmed)).ok_or_else(invalid)?;
    if value <= 0 {
        return Err(invalid());
    }
    value
        .checked_mul(multiplier)
        .ok_or_else(|| format!("--target-size 超出可表示的范围，收到: {text}"))
}

// ── new ──

/// 新建空白占位图：纯色或透明；像素 / 物理 + ppi / 纸型三形态
fn image_new(command_args: &[String]) -> Outcome {
    const COLOR_FLAG: &str = "--color";
    const PPI_FLAGS: [&str; 2] = ["--ppi", "--dpi"];
    const QUALITY_FLAG: &str = "--quality";

    let mut color_spec = "transparent".to_string();
    let mut ppi = 0;
    let mut quality = image::DEFAULT_QUALITY;
    let positional = match scan_positional(
        command_args,
        &[COLOR_FLAG, PPI_FLAGS[0], PPI_FLAGS[1], QUALITY_FLAG],
        |flag, value| {
            match flag {
                COLOR_FLAG => color_spec = value.to_string(),
                flag if PPI_FLAGS.contains(&flag) => ppi = parse_ppi(flag, value)?,
                QUALITY_FLAG => {
                    quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?
                }
                _ => unreachable!("扫描器只交列出的旗标"),
            }
            Ok(())
        },
        |flag| {
            Outcome::error(match flag {
                COLOR_FLAG => "--color 缺少值（transparent/色名/#RRGGBB）".to_string(),
                QUALITY_FLAG => "--quality 缺少值（1-100）".to_string(),
                other => format!("{other} 缺少值（如 300）"),
            })
        },
    ) {
        Ok(positional) => positional,
        Err(scan_outcome) => return scan_outcome,
    };
    let [output_path, size_spec] = positional.as_slice() else {
        return Outcome::error(NEW_USAGE_TEXT);
    };
    let absolute_output = absolute(output_path);
    let before = snapshot(&absolute_output);
    match image::new_blank(&absolute_output, size_spec, &color_spec, ppi, quality) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── convert ──

fn image_convert(command_args: &[String]) -> Outcome {
    const QUALITY_FLAG: &str = "--quality";
    const KEEP_EXIF_FLAG: &str = "--keep-exif";
    let mut quality = 0;
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &[QUALITY_FLAG],
        &[KEEP_EXIF_FLAG],
        |_, value| {
            quality = parse_quality(value, "--quality 需要 1-100 的整数，收到: ")?;
            Ok(())
        },
        |_| Outcome::error("--quality 缺少值（1-100）"),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(CONVERT_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    let keep_exif = flags_seen.contains(&KEEP_EXIF_FLAG);
    let before = snapshot(&absolute_output);
    match image::convert_with_exif(&absolute_input, &absolute_output, quality, keep_exif) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── compress ──

/// compress 的旗标
struct CompressCli {
    quality: i64,
    target_bytes: i64,
    priority: Priority,
    output_path: String,
}

fn image_compress(command_args: &[String], hooks: &Hooks) -> Outcome {
    const FLAGS: [&str; 4] = ["--quality", "--target-size", "--priority", "--output"];
    let mut cli = CompressCli {
        quality: 0,
        target_bytes: 0,
        // 缺省缩尺寸优先（巨图的主因是像素多，质量钉 90 不动）
        priority: Priority::SizeFirst,
        output_path: String::new(),
    };
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &FLAGS,
        &["--keep-exif"],
        |flag, value| {
            match flag {
                "--quality" => {
                    cli.quality = parse_quality(value, "--quality 需要 1-100 的整数，收到: ")?
                }
                "--target-size" => {
                    cli.target_bytes = parse_image_byte_size(value).map_err(Outcome::error)?
                }
                "--priority" => {
                    cli.priority = Priority::parse(value).ok_or_else(|| {
                        Outcome::error(format!(
                            "--priority 需 size|size-first|size-only|quality|quality-first|quality-only，收到: {value}"
                        ))
                    })?;
                }
                "--output" => cli.output_path = value.to_string(),
                _ => unreachable!("扫描器只交列出的旗标"),
            }
            Ok(())
        },
        |flag| {
            Outcome::error(match flag {
                "--quality" => "--quality 缺少值（1-100）",
                "--target-size" => "--target-size 缺少值（如 100KB / 2MB / 500000）",
                "--priority" => {
                    "--priority 缺少值（size-first=先缩尺寸 / size-only=只缩尺寸 / quality-first=先降画质 / quality-only=只降画质）"
                }
                _ => "--output 缺少值",
            })
        },
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let keep_exif = flags_seen.contains(&"--keep-exif");
    let [input_path] = positional.as_slice() else {
        return Outcome::error(COMPRESS_USAGE_TEXT);
    };
    if cli.target_bytes > 0 && cli.quality > 0 {
        return Outcome::error("--target-size 与 --quality 互斥（自动二分 vs 手动定质量）");
    }
    let absolute_input = absolute(input_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    // 没给 --output：就地覆盖
    let absolute_output = if cli.output_path.is_empty() {
        absolute_input.clone()
    } else {
        absolute(&cli.output_path)
    };
    let before = snapshot(&absolute_output);
    if cli.target_bytes > 0 {
        let logf = |message: String| hooks.logf(message);
        match image::compress_target_size(
            &absolute_input,
            &absolute_output,
            cli.target_bytes,
            cli.priority,
            &logf,
        ) {
            // 目标体积由 CLI 回填（引擎层是纯函数）
            Ok(mut result) => {
                result.target_bytes = cli.target_bytes;
                Outcome::success_json(&result.to_json())
            }
            Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
        }
    } else {
        match image::compress_with_exif(&absolute_input, &absolute_output, cli.quality, keep_exif) {
            Ok(result) => Outcome::success_json(&result.to_json()),
            Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
        }
    }
}

// ── info ──

fn image_info(command_args: &[String]) -> Outcome {
    // 这条命令没有带值旗标：不以 `-` 开头的都是位置参数
    let positional: Vec<String> = command_args
        .iter()
        .filter(|argument| !argument.starts_with('-'))
        .cloned()
        .collect();
    let [input_path] = positional.as_slice() else {
        return Outcome::error(INFO_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    match image::info(&absolute_input) {
        Ok(InfoReport::Heic { info, video_path }) => {
            Outcome::success_json(&heic_info_json(&info, video_path))
        }
        Ok(InfoReport::Image(info)) => Outcome::success_json(&info.to_json()),
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// HEIC 家族：常规字段（宽高、编码名、方向）之后多两键——`is_livephoto`，找到配对视频时再带 `video_path`
fn heic_info_json(info: &image::ImageInfo, video_path: Option<String>) -> Json {
    let mut extra = vec![("is_livephoto", Json::Bool(video_path.is_some()))];
    if let Some(video_path) = video_path {
        extra.push(("video_path", Json::str(video_path)));
    }
    info.to_json_with(extra)
}

// ── 几何变换 ──

fn image_transform(kind: &str, command_args: &[String]) -> Outcome {
    const QUALITY_FLAG: &str = "--quality";
    let mut quality = image::DEFAULT_QUALITY;
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &[QUALITY_FLAG],
        &["--keep-exif"],
        |_, value| {
            quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?;
            Ok(())
        },
        |_| Outcome::error("--quality 缺少值（1-100）"),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(format!(
            "用法: image {kind} <输入> <输出> [--quality N]\n纯像素重排（无损）：rotate-left=逆时针90° / rotate-right=顺时针90° / rotate-180 / mirror=左右镜像 / flip=上下镜像"
        ));
    };
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    let keep_exif = flags_seen.contains(&"--keep-exif");
    let before = snapshot(&absolute_output);
    match image::transform_with_exif(&absolute_input, &absolute_output, kind, quality, keep_exif) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── merge ──

fn image_merge(command_args: &[String]) -> Outcome {
    const REFERENCE_FLAGS: [&str; 2] = ["--reference", "--ref"];
    const DIRECTION_FLAG: &str = "--direction";
    const GAP_FLAG: &str = "--gap";
    const QUALITY_FLAG: &str = "--quality";

    let mut reference_path = String::new();
    let mut direction = "vertical".to_string();
    let mut gap_px: u32 = 0;
    let mut quality = image::DEFAULT_QUALITY;
    let positional = match scan_positional(
        command_args,
        &[
            REFERENCE_FLAGS[0],
            REFERENCE_FLAGS[1],
            DIRECTION_FLAG,
            GAP_FLAG,
            QUALITY_FLAG,
        ],
        |flag, value| {
            match flag {
                flag if REFERENCE_FLAGS.contains(&flag) => reference_path = value.to_string(),
                DIRECTION_FLAG => {
                    direction = value.to_string();
                    if direction != "vertical" && direction != "horizontal" {
                        return Err(Outcome::error(format!(
                            "--direction 需 vertical 或 horizontal，收到: {direction}"
                        )));
                    }
                }
                GAP_FLAG => {
                    gap_px = value
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| Outcome::error(format!("--gap 需非负整数像素，收到: {value}")))?;
                }
                QUALITY_FLAG => {
                    quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?
                }
                _ => unreachable!("扫描器只交列出的旗标"),
            }
            Ok(())
        },
        |flag| {
            Outcome::error(match flag {
                flag if REFERENCE_FLAGS.contains(&flag) => {
                    "--reference 缺少值（基准图片路径）".to_string()
                }
                DIRECTION_FLAG => {
                    "--direction 缺少值（vertical=上下长图 / horizontal=左右排开）".to_string()
                }
                GAP_FLAG => "--gap 缺少值（像素间距，如 8）".to_string(),
                _ => "--quality 缺少值（1-100）".to_string(),
            })
        },
    ) {
        Ok(positional) => positional,
        Err(scan_outcome) => return scan_outcome,
    };
    // 末位是输出，前面至少两张输入
    if positional.len() < 3 {
        return Outcome::error(MERGE_USAGE_TEXT);
    }
    let (input_paths, output_path) = positional.split_at(positional.len() - 1);
    let mut absolute_inputs = Vec::with_capacity(input_paths.len());
    for input_path in input_paths {
        let absolute_input = absolute(input_path);
        if std::fs::metadata(&absolute_input).is_err() {
            return Outcome::error(format!("图片不存在：{absolute_input}"));
        }
        absolute_inputs.push(absolute_input);
    }
    let absolute_output = absolute(&output_path[0]);
    let absolute_reference = if reference_path.is_empty() {
        String::new()
    } else {
        absolute(&reference_path)
    };
    let before = snapshot(&absolute_output);
    match image::merge_with_gap(
        &absolute_inputs,
        &absolute_output,
        &absolute_reference,
        &direction,
        gap_px,
        quality,
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── resize ──

/// resize 的旗标：像素目标先落在 `options` 里，物理尺寸另记，最后换算
struct ResizeCli {
    options: ResizeOptions,
    cm_width: f64,
    cm_height: f64,
    inch_width: f64,
    inch_height: f64,
    ppi: i64,
    /// 可选综合 `--size WxH[px|mm|cm|in]` 简写（配 `--exact` 决定强制拉伸或等比适配框）
    size_spec: String,
}

/// 物理尺寸双数值规格（WxH，两侧都必须给——如 35x45）。只定一侧是显式旗标的事
/// （`--mm-w` / `--mm-h`），不做单值猜宽高的隐式语义
fn parse_dual_spec(spec: &str, flag_name: &str) -> Result<(f64, f64), Outcome> {
    match spec.split_once('x') {
        Some((width_text, height_text)) if !width_text.is_empty() && !height_text.is_empty() => {
            Ok((
                parse_single_spec(width_text, &format!("{flag_name} 宽度"))?,
                parse_single_spec(height_text, &format!("{flag_name} 高度"))?,
            ))
        }
        _ => Err(Outcome::error(format!(
            "{flag_name} 需 WxH 双数值（如 35x45）；只定一侧用 {flag_name}-w / {flag_name}-h，收到: {spec}"
        ))),
    }
}

/// 物理尺寸一侧的值：正数
fn parse_single_spec(text: &str, label: &str) -> Result<f64, Outcome> {
    match text.parse::<f64>() {
        Ok(value) if value > 0.0 => Ok(value),
        _ => Err(Outcome::error(format!("{label} 需正数，收到: {text}"))),
    }
}

impl ResizeCli {
    fn apply_flag(&mut self, flag: &str, value: &str) -> Result<(), Outcome> {
        match flag {
            "--cm" | "--mm" => {
                let (spec_width, spec_height) = parse_dual_spec(value, flag)?;
                // mm → cm（÷10）
                let divisor = if flag == "--mm" { 10.0 } else { 1.0 };
                self.cm_width = spec_width / divisor;
                self.cm_height = spec_height / divisor;
            }
            "--cm-w" | "--cm-h" | "--mm-w" | "--mm-h" => {
                let side_value = parse_single_spec(value, flag)?;
                let (slot, divisor) = match flag {
                    "--cm-w" => (&mut self.cm_width, 1.0),
                    "--cm-h" => (&mut self.cm_height, 1.0),
                    "--mm-w" => (&mut self.cm_width, 10.0),
                    _ => (&mut self.cm_height, 10.0),
                };
                *slot = side_value / divisor;
            }
            "--inch" => {
                let (spec_width, spec_height) = parse_dual_spec(value, flag)?;
                self.inch_width = spec_width;
                self.inch_height = spec_height;
            }
            "--inch-w" | "--inch-h" => {
                let side_value = parse_single_spec(value, flag)?;
                if flag == "--inch-w" {
                    self.inch_width = side_value;
                } else {
                    self.inch_height = side_value;
                }
            }
            "--ppi" | "--dpi" => self.ppi = parse_ppi(flag, value)?,
            "--width" => {
                self.options.width =
                    positive_int(value, format!("--width 需正整数，收到: {value}"))?;
            }
            "--height" => {
                self.options.height =
                    positive_int(value, format!("--height 需正整数，收到: {value}"))?;
            }
            "--percent" => {
                self.options.percent = match args::parse_int_strict(value) {
                    Some(percent) if percent > 0 && percent < 100 => percent,
                    _ => {
                        return Err(Outcome::error(format!(
                            "--percent 需要 1-99 的整数（缩小），收到: {value}"
                        )));
                    }
                };
            }
            "--max" => match value.split_once('x') {
                Some((width_text, height_text)) => {
                    self.options.max_width = positive_int(
                        width_text,
                        format!("--max 宽度需正整数，收到: {width_text}"),
                    )?;
                    self.options.max_height = positive_int(
                        height_text,
                        format!("--max 高度需正整数，收到: {height_text}"),
                    )?;
                }
                None => {
                    return Err(Outcome::error(format!(
                        "--max 需 WxH 格式（如 1920x1080），收到: {value}"
                    )));
                }
            },
            "--quality" => {
                self.options.quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?;
            }
            "--size" => {
                self.size_spec = value.trim().to_string();
            }
            _ => unreachable!("扫描器只交列出的旗标"),
        }
        Ok(())
    }

    fn missing_value(flag: &str) -> Outcome {
        Outcome::error(match flag {
            "--cm" | "--mm" => format!(
                "{flag} 缺少值（WxH 双数值，如 3.5x4.5 / 35x45；只定一侧用 {flag}-w / {flag}-h）"
            ),
            "--inch" => {
                "--inch 缺少值（WxH 双数值，如 3.5x5；只定一侧用 --inch-w / --inch-h）".to_string()
            }
            "--ppi" | "--dpi" => format!("{flag} 缺少值（如 300）"),
            "--width" | "--height" => format!("{flag} 缺少值"),
            "--percent" => "--percent 缺少值（1-99）".to_string(),
            "--max" => "--max 缺少值（如 1920x1080）".to_string(),
            "--size" => "--size 缺少值（如 1920x1080 / 35x45mm）".to_string(),
            "--quality" => "--quality 缺少值（1-100）".to_string(),
            other => format!("{other} 缺少值（正数）"),
        })
    }
}

fn image_resize(command_args: &[String], hooks: &Hooks) -> Outcome {
    const VALUE_FLAGS: [&str; 17] = [
        "--cm",
        "--mm",
        "--cm-w",
        "--cm-h",
        "--mm-w",
        "--mm-h",
        "--inch",
        "--inch-w",
        "--inch-h",
        "--ppi",
        "--dpi",
        "--width",
        "--height",
        "--percent",
        "--max",
        "--size",
        "--quality",
    ];
    let mut cli = ResizeCli {
        options: ResizeOptions::default(),
        cm_width: 0.0,
        cm_height: 0.0,
        inch_width: 0.0,
        inch_height: 0.0,
        ppi: 0,
        size_spec: String::new(),
    };
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &VALUE_FLAGS,
        &["--exact", "--keep-exif"],
        |flag, value| cli.apply_flag(flag, value),
        ResizeCli::missing_value,
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    cli.options.keep_exif = flags_seen.contains(&"--keep-exif");
    let exact_size = flags_seen.contains(&"--exact");
    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(RESIZE_USAGE_TEXT);
    };
    // 解析综合 `--size WxH[px|mm|cm|in]` 简写
    if !cli.size_spec.is_empty() {
        let lower = cli.size_spec.to_ascii_lowercase();
        let (body, unit) = if let Some(s) = lower.strip_suffix("mm") {
            (s, "mm")
        } else if let Some(s) = lower.strip_suffix("cm") {
            (s, "cm")
        } else if let Some(s) = lower.strip_suffix("inch") {
            (s, "in")
        } else if let Some(s) = lower.strip_suffix("in") {
            (s, "in")
        } else if let Some(s) = lower.strip_suffix("px") {
            (s, "px")
        } else {
            (lower.as_str(), "px")
        };
        let (spec_w, spec_h) = match parse_dual_spec(body, "--size") {
            Ok(dims) => dims,
            Err(outcome) => return outcome,
        };
        let (px_w, px_h) = match unit {
            "mm" => (
                image::cm_to_pixels(spec_w / 10.0, cli.ppi),
                image::cm_to_pixels(spec_h / 10.0, cli.ppi),
            ),
            "cm" => (
                image::cm_to_pixels(spec_w, cli.ppi),
                image::cm_to_pixels(spec_h, cli.ppi),
            ),
            "in" => (
                image::inch_to_pixels(spec_w, cli.ppi),
                image::inch_to_pixels(spec_h, cli.ppi),
            ),
            _ => (spec_w.round() as i64, spec_h.round() as i64),
        };
        if exact_size {
            cli.options.width = px_w.max(1);
            cli.options.height = px_h.max(1);
        } else {
            cli.options.max_width = px_w.max(1);
            cli.options.max_height = px_h.max(1);
        }
    }
    // 物理尺寸 → 像素换算（cm/inch 优先于像素参数；宽高独立——只给一侧另一侧按比例）
    let physical = if cli.cm_width > 0.0 || cli.cm_height > 0.0 {
        if cli.cm_width > 0.0 {
            cli.options.width = image::cm_to_pixels(cli.cm_width, cli.ppi);
        }
        if cli.cm_height > 0.0 {
            cli.options.height = image::cm_to_pixels(cli.cm_height, cli.ppi);
        }
        Some(("cm", cli.cm_width, cli.cm_height))
    } else if cli.inch_width > 0.0 || cli.inch_height > 0.0 {
        if cli.inch_width > 0.0 {
            cli.options.width = image::inch_to_pixels(cli.inch_width, cli.ppi);
        }
        if cli.inch_height > 0.0 {
            cli.options.height = image::inch_to_pixels(cli.inch_height, cli.ppi);
        }
        Some(("inch", cli.inch_width, cli.inch_height))
    } else {
        None
    };
    if cli.options.width == 0
        && cli.options.height == 0
        && cli.options.percent == 0
        && cli.options.max_width == 0
    {
        return Outcome::error(
            "需要指定缩放方式：--cm / --inch / --width / --height / --percent / --max",
        );
    }
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    // 物理尺寸换算成多少像素记一行过程日志。只定一侧时另一侧按比例——目标尺寸读文件头算出来
    // （Go 在这里对按比例的那一侧记 0）
    if let Some((unit, width, height)) = physical {
        let target = match image::resize_target(&absolute_input, &cli.options) {
            Ok(target) => target,
            Err(engine_err) => return Outcome::error(engine_err.to_string()),
        };
        hooks.logf(physical_log_line((width, height), unit, cli.ppi, target));
    }
    let before = snapshot(&absolute_output);
    match image::resize(&absolute_input, &absolute_output, &cli.options) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

/// 过程日志：`物理尺寸 5.50cm × 按比例 @ 300 PPI → 650 × 365 像素`
fn physical_log_line(
    (width, height): (f64, f64),
    unit: &str,
    ppi: i64,
    target: (i64, i64),
) -> String {
    let side_label = |value: f64| {
        if value > 0.0 {
            format!("{value:.2}{unit}")
        } else {
            "按比例".to_string()
        }
    };
    format!(
        "物理尺寸 {} × {} @ {} PPI → {} × {} 像素",
        side_label(width),
        side_label(height),
        image::physical_ppi(ppi),
        target.0,
        target.1
    )
}

// ── livephoto ──

fn image_livephoto(command_args: &[String]) -> Outcome {
    let mut explicit_output_dir = String::new();
    let positional = match scan_positional(
        command_args,
        &["--output-dir", "-o"],
        |_, value| {
            explicit_output_dir = value.to_string();
            Ok(())
        },
        |flag| Outcome::error(format!("{flag} 缺少值（输出目录）")),
    ) {
        Ok(positional) => positional,
        Err(scan_outcome) => return scan_outcome,
    };
    let [heic_path, rest @ ..] = positional.as_slice() else {
        return Outcome::error(LIVEPHOTO_USAGE_TEXT);
    };
    let absolute_input = absolute(heic_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    let live = image::detect_live_photo(&absolute_input);
    let Some(video_path) = &live.video_path else {
        return Outcome::success_json(&Json::object(vec![
            ("heic_path", Json::str(&live.heic_path)),
            ("has_video", Json::Bool(false)),
            ("video_path", Json::Null),
        ]));
    };
    let output_dir = if !explicit_output_dir.is_empty() {
        explicit_output_dir.as_str()
    } else {
        rest.first().map(String::as_str).unwrap_or("")
    };
    match image::extract_live_photo_video(&absolute_input, output_dir) {
        Ok(extracted) => {
            let size_bytes = std::fs::metadata(&extracted)
                .map(|metadata| i64::try_from(metadata.len()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            Outcome::success_json(&Json::object(vec![
                ("heic_path", Json::str(&live.heic_path)),
                ("has_video", Json::Bool(true)),
                ("video_path", Json::str(video_path)),
                ("extracted", Json::str(extracted)),
                ("size_bytes", Json::Int(size_bytes)),
            ]))
        }
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

// ── crop ──

fn image_crop(command_args: &[String]) -> Outcome {
    let mut x: Option<u32> = None;
    let mut y: Option<u32> = None;
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut quality: i64 = 0;
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &["--x", "--y", "--width", "--height", "--quality"],
        &["--keep-exif"],
        |flag, value| {
            match flag {
                "--x" => {
                    x = Some(
                        value
                            .trim()
                            .parse::<u32>()
                            .map_err(|_| Outcome::error(format!("--x 需非负整数，收到: {value}")))?,
                    );
                }
                "--y" => {
                    y = Some(
                        value
                            .trim()
                            .parse::<u32>()
                            .map_err(|_| Outcome::error(format!("--y 需非负整数，收到: {value}")))?,
                    );
                }
                "--width" => {
                    let parsed = positive_int(value, format!("--width 需正整数，收到: {value}"))?;
                    width = Some(u32::try_from(parsed).unwrap_or(u32::MAX));
                }
                "--height" => {
                    let parsed = positive_int(value, format!("--height 需正整数，收到: {value}"))?;
                    height = Some(u32::try_from(parsed).unwrap_or(u32::MAX));
                }
                "--quality" => {
                    quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?;
                }
                _ => unreachable!("扫描器只交列出的旗标"),
            }
            Ok(())
        },
        |flag| Outcome::error(format!("{flag} 缺少值")),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(CROP_USAGE_TEXT);
    };
    let (Some(width), Some(height)) = (width, height) else {
        return Outcome::error(CROP_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    let keep_exif = flags_seen.contains(&"--keep-exif");
    let before = snapshot(&absolute_output);
    match image::edit::crop_with_exif(
        &absolute_input,
        &absolute_output,
        x.unwrap_or(0),
        y.unwrap_or(0),
        width,
        height,
        quality,
        keep_exif,
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── watermark ──

fn image_watermark(command_args: &[String]) -> Outcome {
    let mut options = image::edit::WatermarkOptions::default();
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &[
            "--image",
            "--text",
            "--position",
            "--opacity",
            "--scale",
            "--margin",
            "--quality",
        ],
        &["--keep-exif"],
        |flag, value| {
            match flag {
                "--image" => options.watermark_image = Some(absolute(value)),
                "--text" => options.text = Some(value.to_string()),
                "--position" => {
                    options.position = image::edit::WatermarkPosition::parse(value).ok_or_else(
                        || {
                            Outcome::error(format!(
                                "--position 非法（可选 top-left/top-center/top-right/center-left/center/center-right/bottom-left/bottom-center/bottom-right/tile），收到: {value}"
                            ))
                        },
                    )?;
                }
                "--opacity" => {
                    let parsed = parse_quality(value, "--opacity 需 1-100 的整数，收到: ")?;
                    options.opacity = parsed as u8;
                }
                "--scale" => {
                    let parsed = args::parse_int_strict(value)
                        .filter(|v| (0..=100).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!("--scale 需 0-100 的整数，收到: {value}"))
                        })?;
                    options.scale_percent = parsed as u8;
                }
                "--margin" => {
                    options.margin = value
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| Outcome::error(format!("--margin 需非负整数，收到: {value}")))?;
                }
                "--quality" => {
                    options.quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?;
                }
                _ => unreachable!("扫描器只交列出的旗标"),
            }
            Ok(())
        },
        |flag| Outcome::error(format!("{flag} 缺少值")),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    options.keep_exif = flags_seen.contains(&"--keep-exif");
    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(WATERMARK_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    if let Some(wm_img) = &options.watermark_image
        && std::fs::metadata(wm_img).is_err()
    {
        return Outcome::error(format!("水印图片不存在：{wm_img}"));
    }
    let before = snapshot(&absolute_output);
    match image::edit::watermark(&absolute_input, &absolute_output, &options) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

// ── filter ──

fn image_filter(command_args: &[String]) -> Outcome {
    let mut options = image::edit::FilterOptions::default();
    let (positional, flags_seen) = match scan_positional_with_flags(
        command_args,
        &[
            "--brightness",
            "--contrast",
            "--saturation",
            "--hue",
            "--blur",
            "--sharpen",
            "--quality",
        ],
        &["--grayscale", "--invert", "--sepia", "--keep-exif"],
        |flag, value| {
            match flag {
                "--brightness" => {
                    let parsed = args::parse_int_strict(value)
                        .filter(|v| (-100..=100).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!("--brightness 需 -100..100 的整数，收到: {value}"))
                        })?;
                    options.brightness = parsed as i32;
                }
                "--contrast" => {
                    let parsed = value
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && (-100.0..=100.0).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!("--contrast 需 -100..100 的数字，收到: {value}"))
                        })?;
                    options.contrast = parsed;
                }
                "--saturation" => {
                    let parsed = value
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && (-100.0..=100.0).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!(
                                "--saturation 需 -100..100 的数字，收到: {value}"
                            ))
                        })?;
                    options.saturation = parsed;
                }
                "--hue" => {
                    let parsed = args::parse_int_strict(value)
                        .filter(|v| (-180..=180).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!("--hue 需 -180..180 的整数角度，收到: {value}"))
                        })?;
                    options.hue = parsed as i32;
                }
                "--blur" => {
                    let parsed = value
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && (0.0..=20.0).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!("--blur 需 0..20 的数字，收到: {value}"))
                        })?;
                    options.blur = parsed;
                }
                "--sharpen" => {
                    let parsed = value
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && (0.0..=10.0).contains(v))
                        .ok_or_else(|| {
                            Outcome::error(format!("--sharpen 需 0..10 的数字，收到: {value}"))
                        })?;
                    options.sharpen = parsed;
                }
                "--quality" => {
                    options.quality = parse_quality(value, "--quality 需 1-100 的整数，收到: ")?;
                }
                _ => unreachable!("扫描器只交列出的旗标"),
            }
            Ok(())
        },
        |flag| Outcome::error(format!("{flag} 缺少值")),
    ) {
        Ok(scanned) => scanned,
        Err(scan_outcome) => return scan_outcome,
    };
    options.grayscale = flags_seen.contains(&"--grayscale");
    options.invert = flags_seen.contains(&"--invert");
    options.sepia = flags_seen.contains(&"--sepia");
    options.keep_exif = flags_seen.contains(&"--keep-exif");

    let [input_path, output_path] = positional.as_slice() else {
        return Outcome::error(FILTER_USAGE_TEXT);
    };
    let absolute_input = absolute(input_path);
    let absolute_output = absolute(output_path);
    if std::fs::metadata(&absolute_input).is_err() {
        return missing_path(&absolute_input);
    }
    let before = snapshot(&absolute_output);
    match image::edit::filter(&absolute_input, &absolute_output, &options) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(&absolute_output, before, engine_err),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::testutil::{ScratchDir, argv, error_text, stdout_text};
    use super::*;
    use crate::contract::LogLine;

    /// 跑一条 image：过程日志收进向量，返回输出与日志
    fn run(args: &[&str]) -> (Outcome, Vec<String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log_lines = Arc::clone(&lines);
        let hooks = Hooks {
            log: Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let outcome = run_image(&argv(args), &hooks);
        (outcome, lines.lock().expect("日志锁").clone())
    }

    /// 造一张红色源图
    fn make_source(dir: &ScratchDir, name: &str, size_spec: &str) -> String {
        let path = dir.path(name);
        image::new_blank(&path, size_spec, "red", 0, image::DEFAULT_QUALITY).expect("造源图");
        path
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

    #[test]
    fn unknown_subcommand_reports_usage() {
        // 没给子命令、认不出、或只有旗标
        for args in [vec![], vec!["nosuch"], vec!["--flag", "x"]] {
            assert_errors(&args, USAGE_TEXT);
        }
    }

    #[test]
    fn convert_flags_and_missing_input() {
        let dir = ScratchDir::new("image", "convert");
        // 路径带空格与中文
        let source = make_source(&dir, "源 图.png", "40x30");
        let output = dir.path("out.jpg");
        let (outcome, _) = run(&["convert", &source, &output, "--quality", "50", "--unknown"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(stdout_text(&outcome).contains(r#""target_format":"jpg""#));
        assert!(std::fs::metadata(&output).is_ok());

        // 认得的旗标：缺值与非法值的文案；未知旗标静默忽略
        assert_errors(&["convert", "--quality"], "--quality 缺少值（1-100）");
        assert_errors(
            &["convert", "--quality", "0"],
            "--quality 需要 1-100 的整数，收到: 0",
        );
        assert_errors(&["convert", "only-one"], CONVERT_USAGE_TEXT);
        let missing = dir.path("missing.png");
        assert_errors(
            &["convert", &missing, &output],
            &format!("路径不存在：{missing}"),
        );
    }

    /// 失败不伤用户已有的文件（Go 在这几处都会把文件删掉）
    #[test]
    fn failed_commands_keep_existing_files() {
        let dir = ScratchDir::new("image", "keep");
        let source = make_source(&dir, "photo.png", "40x30");
        let original = std::fs::read(&source).expect("读源图");

        // 就地压缩：png 没有质量维度——报错，源文件必须原样还在
        let (outcome, _) = run(&["compress", &source, "--target-size", "10KB"]);
        let message = error_text(&outcome);
        assert!(message.contains("无质量维度"), "{message}");
        assert_eq!(std::fs::read(&source).expect("读源图"), original);

        // 输出路径上已有的文件：尺寸给错了也不删
        let (outcome, _) = run(&["new", &source, "abc"]);
        assert!(error_text(&outcome).starts_with("尺寸规格非法: abc"));
        assert_eq!(std::fs::read(&source).expect("读源图"), original);

        // 没造出来的新文件不留
        let fresh = dir.path("fresh.png");
        let (outcome, _) = run(&["new", &fresh, "abc"]);
        assert_eq!(outcome.exit_code, 1);
        assert!(std::fs::metadata(&fresh).is_err());
    }

    #[test]
    fn compress_flag_texts() {
        let dir = ScratchDir::new("image", "compress");
        let source = make_source(&dir, "a.png", "20x20");
        assert_errors(
            &["compress", &source, "--quality"],
            "--quality 缺少值（1-100）",
        );
        assert_errors(
            &["compress", &source, "--target-size"],
            "--target-size 缺少值（如 100KB / 2MB / 500000）",
        );
        assert_errors(
            &["compress", &source, "--priority"],
            "--priority 缺少值（size-first=先缩尺寸 / size-only=只缩尺寸 / quality-first=先降画质 / quality-only=只降画质）",
        );
        assert_errors(&["compress", &source, "--output"], "--output 缺少值");
        assert_errors(
            &["compress", &source, "--priority", "both"],
            "--priority 需 size|size-first|size-only|quality|quality-first|quality-only，收到: both",
        );
        assert_errors(
            &["compress", &source, "--target-size", "abc"],
            "--target-size 需要 >0 的体积（如 100KB、2MB、500000），收到: abc",
        );
        assert_errors(
            &[
                "compress",
                &source,
                "--target-size",
                "10KB",
                "--quality",
                "80",
            ],
            "--target-size 与 --quality 互斥（自动二分 vs 手动定质量）",
        );
        assert_errors(&["compress"], COMPRESS_USAGE_TEXT);
        let missing = dir.path("missing.jpg");
        assert_errors(&["compress", &missing], &format!("路径不存在：{missing}"));
    }

    #[test]
    fn byte_size_suffixes() {
        for (text, expected) in [
            ("100KB", 102_400),
            ("2mb", 2_097_152),
            ("1G", 1_073_741_824),
            (" 500000 ", 500_000),
            ("100B", 100),
            ("100k", 102_400),
        ] {
            assert_eq!(parse_image_byte_size(text), Ok(expected), "{text}");
        }
        for text in ["0", "-5", "abc", "", "0KB", "12.5KB"] {
            assert_eq!(
                parse_image_byte_size(text),
                Err(format!(
                    "--target-size 需要 >0 的体积（如 100KB、2MB、500000），收到: {text}"
                ))
            );
        }
    }

    #[test]
    fn resize_flag_texts() {
        let dir = ScratchDir::new("image", "resize");
        let source = make_source(&dir, "wide.png", "1920x1080");
        let output = dir.path("out.png");
        assert_errors(
            &["resize", &source, &output, "--mm"],
            "--mm 缺少值（WxH 双数值，如 3.5x4.5 / 35x45；只定一侧用 --mm-w / --mm-h）",
        );
        // 单值不给猜宽高：报错里指路单侧旗标
        assert_errors(
            &["resize", &source, &output, "--mm", "55"],
            "--mm 需 WxH 双数值（如 35x45）；只定一侧用 --mm-w / --mm-h，收到: 55",
        );
        assert_errors(
            &["resize", &source, &output, "--mm", "0x45"],
            "--mm 宽度 需正数，收到: 0",
        );
        assert_errors(
            &["resize", &source, &output, "--cm-w"],
            "--cm-w 缺少值（正数）",
        );
        assert_errors(
            &["resize", &source, &output, "--inch"],
            "--inch 缺少值（WxH 双数值，如 3.5x5；只定一侧用 --inch-w / --inch-h）",
        );
        assert_errors(
            &["resize", &source, &output, "--ppi", "abc"],
            "--ppi 需 1-2400 的整数，收到: abc",
        );
        assert_errors(
            &["resize", &source, &output, "--dpi"],
            "--dpi 缺少值（如 300）",
        );
        assert_errors(&["resize", &source, &output, "--width"], "--width 缺少值");
        assert_errors(
            &["resize", &source, &output, "--height", "0"],
            "--height 需正整数，收到: 0",
        );
        assert_errors(
            &["resize", &source, &output, "--percent"],
            "--percent 缺少值（1-99）",
        );
        assert_errors(
            &["resize", &source, &output, "--percent", "100"],
            "--percent 需要 1-99 的整数（缩小），收到: 100",
        );
        assert_errors(
            &["resize", &source, &output, "--max"],
            "--max 缺少值（如 1920x1080）",
        );
        assert_errors(
            &["resize", &source, &output, "--max", "1920"],
            "--max 需 WxH 格式（如 1920x1080），收到: 1920",
        );
        assert_errors(
            &["resize", &source, &output, "--max", "x600"],
            "--max 宽度需正整数，收到: ",
        );
        assert_errors(
            &["resize", &source, &output, "--max", "800x0"],
            "--max 高度需正整数，收到: 0",
        );
        // Go 悄悄忽略非法的 --quality；这里报错
        assert_errors(
            &[
                "resize",
                &source,
                &output,
                "--width",
                "10",
                "--quality",
                "abc",
            ],
            "--quality 需 1-100 的整数，收到: abc",
        );
        assert_errors(
            &["resize", &source, &output],
            "需要指定缩放方式：--cm / --inch / --width / --height / --percent / --max",
        );
        assert_errors(&["resize", &source], RESIZE_USAGE_TEXT);
        let missing = dir.path("missing.png");
        assert_errors(
            &["resize", &missing, &output, "--width", "10"],
            &format!("路径不存在：{missing}"),
        );
        // 没有产出
        assert!(std::fs::metadata(&output).is_err());
    }

    /// 物理尺寸 → 像素的换算过程写进日志；只给一侧时另一侧按比例
    #[test]
    fn resize_physical_sizes_log_the_conversion() {
        let dir = ScratchDir::new("image", "physical");
        let source = make_source(&dir, "wide.png", "1920x1080");
        let output = dir.path("out.png");

        let (outcome, logs) = run(&["resize", &source, &output, "--mm", "35x45", "--dpi", "100"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert_eq!(
            logs,
            vec!["物理尺寸 3.50cm × 4.50cm @ 100 PPI → 138 × 177 像素"]
        );
        assert!(stdout_text(&outcome).contains(r#""width":138,"height":177"#));

        // 按比例的那一侧也算出真实像素数（Go 在这里记 0）
        let (outcome, logs) = run(&["resize", &source, &output, "--cm-w", "5.5", "--ppi", "300"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert_eq!(
            logs[0],
            "物理尺寸 5.50cm × 按比例 @ 300 PPI → 650 × 365 像素"
        );
        assert!(stdout_text(&outcome).contains(r#""width":650,"height":365"#));

        let (outcome, logs) = run(&["resize", &source, &output, "--inch-w", "2", "--dpi", "72"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert_eq!(
            logs[0],
            "物理尺寸 2.00inch × 按比例 @ 72 PPI → 144 × 81 像素"
        );

        // 没给 ppi：缺省 300
        let (outcome, logs) = run(&["resize", &source, &output, "--mm-h", "45"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert_eq!(
            logs[0],
            "物理尺寸 按比例 × 4.50cm @ 300 PPI → 944 × 531 像素"
        );
        assert!(stdout_text(&outcome).contains(r#""width":944,"height":531"#));

        // 读不出文件头：报原因，不记换算日志，不留产出
        let broken = dir.path("broken.png");
        std::fs::write(&broken, b"not an image").expect("造坏文件");
        let fresh = dir.path("fresh.png");
        let (outcome, logs) = run(&["resize", &broken, &fresh, "--cm-w", "1"]);
        assert_eq!(outcome.exit_code, 1);
        assert!(error_text(&outcome).starts_with("无法读取图片信息 broken.png"));
        assert!(logs.is_empty(), "{logs:?}");
        assert!(std::fs::metadata(&fresh).is_err());

        // 物理尺寸优先于像素参数
        let (outcome, _) = run(&["resize", &source, &output, "--width", "999", "--cm", "1x1"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(stdout_text(&outcome).contains(r#""width":118,"height":118"#));
    }

    #[test]
    fn transform_and_merge() {
        let dir = ScratchDir::new("image", "geometry");
        let source = make_source(&dir, "a.png", "30x20");
        let output = dir.path("out.png");
        assert_errors(
            &["rotate-left", &source],
            "用法: image rotate-left <输入> <输出> [--quality N]\n纯像素重排（无损）：rotate-left=逆时针90° / rotate-right=顺时针90° / rotate-180 / mirror=左右镜像 / flip=上下镜像",
        );
        assert_errors(
            &["mirror", &source, &output, "--quality", "101"],
            "--quality 需 1-100 的整数，收到: 101",
        );
        assert_errors(
            &["flip", &source, &output, "--quality"],
            "--quality 缺少值（1-100）",
        );
        assert_errors(&["merge", &source, &output], MERGE_USAGE_TEXT);
        assert_errors(
            &[
                "merge",
                &source,
                &source,
                &output,
                "--direction",
                "diagonal",
            ],
            "--direction 需 vertical 或 horizontal，收到: diagonal",
        );
        assert_errors(
            &["merge", &source, &source, &output, "--reference"],
            "--reference 缺少值（基准图片路径）",
        );
        let missing = dir.path("missing.png");
        assert_errors(
            &["merge", &source, &missing, &output],
            &format!("图片不存在：{missing}"),
        );

        // 旋转 90°：宽高对调；目标格式名归一
        let (outcome, _) = run(&["rotate-right", &source, &dir.path("turned.jpg")]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(stdout_text(&outcome).contains(r#""target_format":"jpg","width":20,"height":30"#));

        // 纵向拼接：宽取基准，高相加
        let merged = dir.path("merged.png");
        let (outcome, _) = run(&["merge", &source, &source, &merged]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(stdout_text(&outcome).contains(r#""width":30,"height":40"#));
        assert!(stdout_text(&outcome).contains(
            r#""direction":"vertical","width":30,"height":40,"format":"png","image_count":2"#
        ));
    }

    #[test]
    fn new_flag_texts_and_paper_orientation() {
        let dir = ScratchDir::new("image", "new");
        let output = dir.path("a.png");
        assert_errors(&["new"], NEW_USAGE_TEXT);
        assert_errors(
            &["new", &output, "800x600", "--color"],
            "--color 缺少值（transparent/色名/#RRGGBB）",
        );
        assert_errors(
            &["new", &output, "800x600", "--ppi", "abc"],
            "--ppi 需 1-2400 的整数，收到: abc",
        );
        assert_errors(
            &["new", &output, "800x600", "--quality", "abc"],
            "--quality 需 1-100 的整数，收到: abc",
        );
        assert_errors(
            &["new", &output, "abc"],
            "尺寸规格非法: abc（像素 800x600 / 物理 55x90mm + --ppi / 纸型 a4）",
        );

        // 纸型 legal 自己以 l 结尾：Go 把它当成横版尾缀剥掉了，这里整名先查表
        let legal = dir.path("legal.png");
        let (outcome, _) = run(&["new", &legal, "legal", "--ppi", "72"]);
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        assert!(stdout_text(&outcome).contains(r#""width":612,"height":1008"#));
    }

    /// HEIC 家族的 info 现在读容器头（宽高、编码名、方向）：占位文件不再是「成功 + 一句说明」，如实报读不了。
    /// 真文件的报告在 `rust-cli/tests/image_libav.rs`（要内置的 ffprobe）
    #[test]
    fn heic_info_rejects_placeholders() {
        // 这个测试进程不是 zpack 二进制：把工具指到一个不存在的路径，免得把自己拉起来
        image::set_tool_runner(crate::media::toolprocess::ToolRunner::new(
            "/nonexistent/zpack-probe",
        ));
        let dir = ScratchDir::new("image", "heic");
        let heic = dir.path("IMG_0001.HEIC");
        std::fs::write(&heic, b"ftypheic-placeholder").expect("造占位 HEIC");
        let (outcome, _) = run(&["info", &heic]);
        assert_eq!(outcome.exit_code, 1);
        assert!(stdout_text(&outcome).contains("无法启动内置 ffprobe"));

        assert_errors(&["info"], INFO_USAGE_TEXT);
        let missing = dir.path("missing.png");
        assert_errors(&["info", &missing], &format!("路径不存在：{missing}"));
    }

    /// Go 在 data 里又包了一层 is_success / data；这里是单层信封
    #[test]
    fn livephoto_is_a_single_envelope() {
        let dir = ScratchDir::new("image", "livephoto");
        let heic = dir.path("IMG_0002.heic");
        std::fs::write(&heic, b"ftypheic-placeholder").expect("造占位 HEIC");
        assert_errors(&["livephoto"], LIVEPHOTO_USAGE_TEXT);

        let (outcome, _) = run(&["livephoto", &heic]);
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(
            stdout_text(&outcome),
            format!(
                r#"{{"is_success":true,"data":{{"heic_path":"{heic}","has_video":false,"video_path":null}}}}"#
            )
        );

        // 大小写不敏感的文件系统上 .mov 与 .MOV 是同一个文件，而探测先问 .MOV——按它造
        let video = dir.path("IMG_0002.MOV");
        std::fs::write(&video, b"video").expect("造配对视频");
        let extracted = dir.path("video_IMG_0002.MOV");
        let (outcome, _) = run(&["livephoto", &heic]);
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(
            stdout_text(&outcome),
            format!(
                r#"{{"is_success":true,"data":{{"heic_path":"{heic}","has_video":true,"video_path":"{video}","extracted":"{extracted}","size_bytes":5}}}}"#
            )
        );
        assert_eq!(std::fs::read(&extracted).expect("读拷出来的视频"), b"video");

        let missing = dir.path("missing.heic");
        assert_errors(&["livephoto", &missing], &format!("路径不存在：{missing}"));
    }
}
