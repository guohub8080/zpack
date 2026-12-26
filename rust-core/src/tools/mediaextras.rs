//! media 六个剪辑类子命令的 CLI 面：screenshot / cover / insert-frame / clip / merge / speed
//! （`cli/media.go` 对应函数的移植）。引擎见 `media::extras`。
//!
//! 这六个子命令都关了 cobra 的旗标解析，这里手写扫描：未知旗标静默忽略（也不吃后面的值）——
//! 所以 `media cover a.mp4 c.jpg --output x.mp4` 的输出路径是靠第三个位置参数接住的。
//! 用法文案与报错原文照 Go。
//!
//! 比 Go 多做对的：`media speed` 的产物带音频（Go 把音轨整个丢了）、`media clip` 的产物带画面
//! （Go 只剩音轨）、`media merge` 逐段接音频（Go 只取基准视频的音轨铺满整段）；
//! `media screenshot --every 0` 给出空结果而不是一声不吭地退出 0。

use super::filecmd::{absolute, missing_path, path_exists, scan_positional_with_flags};
use super::mediacmd::strip_extension;
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::gopath;
use crate::media::commands;
use crate::media::extras::{self, ToJson};
use crate::media::studio::{
    self, DelogoMode, DelogoRegion, MetadataOptions, MuxMode, SplitSpec, SubtitleMode,
    VideoFilterOptions,
};
use crate::media::toolprocess::ToolRunner;

const SCREENSHOT_USAGE: &str = "用法: media screenshot <视频> [--time 5.5 | --every 10s | --count 10 | --times 5,10,15] [--output 路径 | --output-dir 目录] [--format jpg|png|webp]";
const COVER_USAGE: &str = "用法: media cover <输入视频> <封面图> [--output 路径]";
const INSERT_FRAME_USAGE: &str =
    "用法: media insert-frame <视频> <封面图> [--front|--back] [--output 路径]（缺省 --front）";
const CLIP_USAGE: &str = "用法: media clip <视频> --seconds-from 起始秒 --seconds-to 结束秒 [--frame-from N --frame-to M] [--output 路径]\n区间语义：左闭右开 [from, to)——from 帧含、to 帧不含（同 Python 切片）";
const MERGE_USAGE: &str = "用法: media merge <视频1> <视频2> [视频3...] [--reference 基准路径] --output 路径\n缺省以第一个视频为基准；--reference 可指定任意一个作为基准（分辨率/编码参数）";
const SPEED_USAGE: &str = "用法: media speed <视频> --factor 1.5 [--pitch-match] [--output 路径]\nfactor > 1 加速，< 1 减速；缺省保音调（快慢不变调）；--pitch-match 音调跟随速度（快放变尖/慢放变低沉）";

/// 带值旗标：(旗标名, 缺值文案)
type ValueFlag = (&'static str, &'static str);

/// 扫参数的结果：位置参数、带值旗标（按出现顺序）、出现过的布尔旗标
#[derive(Debug)]
struct Scanned {
    positional: Vec<String>,
    values: Vec<(&'static str, String)>,
    boolean_flags_seen: Vec<&'static str>,
}

impl Scanned {
    /// 这几个名字（同一个旗标的别名）里最后一次给出的值
    fn last_of(&self, names: &[&str]) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(name, _)| names.contains(name))
            .map(|(_, value)| value.as_str())
    }

    /// 别名组里最后一次「合法」的值：非法的当没给，不覆盖之前给出的合法值
    /// （`--count 5 --count abc` 仍是 5——Go 逐个旗标判合法性，不做整体覆盖）
    fn last_valid<T: Copy>(
        &self,
        names: &[&str],
        fallback: T,
        parse: impl Fn(&str) -> Option<T>,
    ) -> T {
        self.values
            .iter()
            .filter(|(name, _)| names.contains(name))
            .fold(fallback, |current, (_, value)| {
                parse(value).unwrap_or(current)
            })
    }

    fn has(&self, flag: &str) -> bool {
        self.boolean_flags_seen.contains(&flag)
    }
}

/// 扫参数：`value_flags` 里的带值旗标把「旗标名 + 下一个参数」记下来（缺值按登记的文案报错）；
/// 其余以 `-` 开头的静默忽略；不以 `-` 开头的是位置参数
fn scan(
    command_args: &[String],
    value_flags: &[ValueFlag],
    boolean_flags: &[&'static str],
) -> Result<Scanned, Outcome> {
    let mut values: Vec<(&'static str, String)> = Vec::new();
    let collected = scan_positional_with_flags(
        command_args,
        &value_flags
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>(),
        boolean_flags,
        |flag, value| {
            values.push((flag_entry(value_flags, flag).0, value.to_string()));
            Ok(())
        },
        |flag| Outcome::error(flag_entry(value_flags, flag).1),
    );
    let (positional, boolean_flags_seen) = collected?;
    // 扫描结果里是调用方的借用；换成表里的那一项，结果不绑在参数数组的生命周期上
    let boolean_flags_seen = boolean_flags_seen
        .into_iter()
        .filter_map(|flag| boolean_flags.iter().find(|name| **name == flag).copied())
        .collect();
    Ok(Scanned {
        positional,
        values,
        boolean_flags_seen,
    })
}

/// 旗标在表里的那一项：(规范名, 缺值文案)
fn flag_entry(value_flags: &[ValueFlag], flag: &str) -> ValueFlag {
    value_flags
        .iter()
        .copied()
        .find(|(name, _)| *name == flag)
        .unwrap_or_default()
}

fn current_runner() -> Result<ToolRunner, Outcome> {
    ToolRunner::current().map_err(Outcome::error)
}

fn engine_failure(engine_err: crate::archive::EngineError) -> Outcome {
    Outcome::error(engine_err.to_string())
}

/// 引擎的过程日志出口：这六个子命令没有 `--quiet`，照出
fn engine_logger(hooks: &Hooks) -> impl Fn(String) + '_ {
    move |message| hooks.logf(message)
}

/// 输入所在目录里的同名产物：`<基名><中缀><扩展名>`
fn sibling_output(input: &str, middle: &str, extension: &str) -> String {
    gopath::join(&[
        &gopath::dir(input),
        &format!(
            "{}{middle}{extension}",
            strip_extension(&gopath::base(input))
        ),
    ])
}

/// `5.5` / `10s` / `MM:SS` / `HH:MM:SS(.ms)` → 秒；非法值报「无效时间格式」（文案里是去掉 s 的原文）
fn parse_seconds(spec: &str) -> Result<f64, Outcome> {
    let trimmed = super::trim_space(spec);
    let stripped = trimmed.strip_suffix('s').unwrap_or(&trimmed);
    if let Some(secs) = parse_timecode_opt(stripped) {
        return Ok(secs);
    }
    match stripped.parse::<f64>() {
        Ok(seconds) if seconds.is_finite() && seconds >= 0.0 => Ok(seconds),
        _ => Err(Outcome::error(format!("无效时间格式: {stripped}"))),
    }
}

/// 解析 `MM:SS(.ms)` 或 `HH:MM:SS(.ms)` 冒号时间码（不匹配返回 None）
fn parse_timecode_opt(text: &str) -> Option<f64> {
    if !text.contains(':') {
        return None;
    }
    let parts: Vec<&str> = text.split(':').collect();
    match parts.as_slice() {
        [min_str, sec_str] => {
            let mins = min_str.trim().parse::<u64>().ok()?;
            let secs = sec_str.trim().parse::<f64>().ok()?;
            if secs.is_finite() && (0.0..60.0).contains(&secs) {
                Some((mins as f64) * 60.0 + secs)
            } else {
                None
            }
        }
        [hour_str, min_str, sec_str] => {
            let hours = hour_str.trim().parse::<u64>().ok()?;
            let mins = min_str.trim().parse::<u64>().ok()?;
            let secs = sec_str.trim().parse::<f64>().ok()?;
            if mins < 60 && secs.is_finite() && (0.0..60.0).contains(&secs) {
                Some((hours as f64) * 3600.0 + (mins as f64) * 60.0 + secs)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `--factor` 的原文 → 倍率：不在 (0, 10] 里报错
fn parse_speed_factor(text: &str) -> Result<f64, Outcome> {
    match text.parse::<f64>() {
        Ok(factor) if factor > 0.0 && factor <= 10.0 => Ok(factor),
        _ => Err(Outcome::error(format!(
            "--factor 需 0.1-10 的正数，收到: {text}"
        ))),
    }
}

/// 缺省输出名里的倍率：快放一位小数、其余两位（`1.5x` / `0.80x`）
fn speed_text(factor: f64) -> String {
    if factor > 1.0 {
        format!("{factor:.1}")
    } else {
        format!("{factor:.2}")
    }
}

/// 非负数（`--seconds-from` 的合法值，也支持 `10s` 与 `HH:MM:SS`）
fn parse_non_negative(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let stripped = trimmed.strip_suffix('s').unwrap_or(trimmed);
    if let Some(tc) = parse_timecode_opt(stripped) {
        return Some(tc);
    }
    stripped
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
}

/// 正数（`--seconds-to` 的合法值，也支持 `10s` 与 `HH:MM:SS`）
fn parse_positive(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let stripped = trimmed.strip_suffix('s').unwrap_or(trimmed);
    if let Some(tc) = parse_timecode_opt(stripped) {
        return (tc > 0.0).then_some(tc);
    }
    stripped
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
}

/// 正整数（`--count` 的合法值）
fn parse_positive_count(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|count| *count > 0)
}

/// 起始帧号的合法值：0 起
fn parse_frame_from(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|frame| *frame >= 0)
}

/// 结束帧号（不含）的合法值：必须 > 0
fn parse_frame_to(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|frame| *frame > 0)
}

/// 帧号没给时的占位（Go 同款）
const NO_FRAME: i64 = -1;

/// `media screenshot <视频>`：单帧（`--time`）或多帧（`--every` / `--count` / `--times`），缺省中间帧
pub fn run_screenshot(command_args: &[String], _hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--time", "--time 缺少值（如 5.5 或 10s 或 00:01:20）"),
            ("--at", "--at 缺少值（如 5.5 或 00:01:20）"),
            ("--every", "--every 缺少值（如 10s 或 30）"),
            ("--count", "--count 缺少值"),
            ("--times", "--times 缺少值（如 5,10,15）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
            ("--output-dir", "--output-dir 缺少值"),
            ("--format", "--format 缺少值（jpg/png/webp）"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(SCREENSHOT_USAGE);
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let format = scanned.last_of(&["--format"]).unwrap_or("jpg").to_string();
    let output_dir = scanned.last_of(&["--output-dir"]).unwrap_or("").to_string();
    // 单帧的输出：优先 --output/-o，其次第 2 位置参数，没给 = 同目录 `<基名>_shot.<格式>`
    let single_output = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_shot", &format!(".{format}")));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    // 探测视频时长
    let report = match commands::info(&runner, &absolute_input) {
        Ok(report) => report,
        Err(engine_err) => return engine_failure(engine_err),
    };
    let duration = report.duration_seconds;
    // 带封面的音频文件也在这里挡下：封面不算视频流
    if report.video.is_none() {
        return Outcome::error("无视频流");
    }
    let run_batch = |timestamps: &[f64]| match extras::screenshot_batch(
        &runner,
        &absolute_input,
        timestamps,
        &output_dir,
        &format,
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    };

    if let Some(time_spec) = scanned.last_of(&["--time", "--at"]) {
        // 单帧
        let timestamp = match parse_seconds(time_spec) {
            Ok(timestamp) => timestamp,
            Err(outcome) => return outcome,
        };
        if timestamp >= duration {
            return Outcome::error(format!(
                "时间 {:.1}s 超出视频时长 {:.1}s",
                timestamp, duration
            ));
        }
        return match extras::screenshot(&runner, &absolute_input, timestamp, &single_output) {
            Ok(result) => Outcome::success_json(&result.to_json()),
            Err(engine_err) => engine_failure(engine_err),
        };
    }
    if let Some(every_spec) = scanned.last_of(&["--every"]) {
        // 等间隔
        let interval = match parse_seconds(every_spec) {
            Ok(interval) => interval,
            Err(outcome) => return outcome,
        };
        // 间隔为 0：没有时间点可截，给空结果（Go 在这里一声不吭地退出 0，stdout 没有最终输出）
        if interval <= 0.0 {
            return run_batch(&[]);
        }
        let timestamps = extras::generate_timestamps(duration, 0, interval, "interval");
        if timestamps.is_empty() {
            return Outcome::error(format!(
                "间隔 {:.1}s 超出视频时长 {:.1}s",
                interval, duration
            ));
        }
        return run_batch(&timestamps);
    }
    let count = scanned.last_valid(&["--count"], 0, parse_positive_count);
    if count > 0 {
        // 均匀分布
        let timestamps = extras::generate_timestamps(duration, count, 0.0, "evenly");
        return run_batch(&timestamps);
    }
    if let Some(times_list) = scanned.last_of(&["--times"]) {
        // 指定时间列表
        let timestamps = match times_list
            .split(',')
            .map(parse_seconds)
            .collect::<Result<Vec<f64>, Outcome>>()
        {
            Ok(timestamps) => timestamps,
            Err(outcome) => return outcome,
        };
        if timestamps.is_empty() {
            return Outcome::error("--times 至少需要一个有效时间点");
        }
        return run_batch(&timestamps);
    }
    // 缺省：中间帧
    match extras::screenshot(&runner, &absolute_input, duration / 2.0, &single_output) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    }
}

/// cover / insert-frame 共用：前两个位置参数 = 视频与封面图（都要存在），第三个（有则）是输出路径；
/// 缺省输出 = 同目录 `<基名><中缀><原扩展名>`
fn video_cover_output(
    scanned: &Scanned,
    middle: &str,
) -> Result<(String, String, String), Outcome> {
    let absolute_input = absolute(&scanned.positional[0]);
    let absolute_cover = absolute(&scanned.positional[1]);
    if !path_exists(&absolute_input) {
        return Err(Outcome::error(format!("视频不存在：{absolute_input}")));
    }
    if !path_exists(&absolute_cover) {
        return Err(Outcome::error(format!("封面图不存在：{absolute_cover}")));
    }
    let output_path = match scanned.positional.get(2) {
        Some(output) => absolute(output),
        None => sibling_output(&absolute_input, middle, gopath::ext(&absolute_input)),
    };
    Ok((absolute_input, absolute_cover, output_path))
}

/// `media cover <输入视频> <封面图> [--output 路径]`：内嵌封面（视频流零重编）
pub fn run_cover(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[("--output", "--output 缺少值"), ("-o", "--output 缺少值")],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.len() < 2 {
        return Outcome::error(COVER_USAGE);
    }
    let (absolute_input, absolute_cover, default_out) =
        match video_cover_output(&scanned, "_cover") {
            Ok(paths) => paths,
            Err(outcome) => return outcome,
        };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .map(absolute)
        .unwrap_or(default_out);
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match extras::add_cover(
        &runner,
        &absolute_input,
        &absolute_cover,
        &output_path,
        &engine_logger(hooks),
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    }
}

/// `media insert-frame <视频> <封面图> [--front|--back | --at 秒 --duration 秒] [--output 路径]`：
/// 在开头/末尾插 1 帧，或指定 `--at` / `--duration` 在任意时刻插入指定时长静态画面卡
pub fn run_insert_frame(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--at", "--at 缺少值（插入时间点，如 0 或 00:00:05）"),
            ("--duration", "--duration 缺少值（停留秒数，如 2）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &["--front", "--back"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.len() < 2 {
        return Outcome::error(INSERT_FRAME_USAGE);
    }
    let (absolute_input, absolute_cover, default_out) =
        match video_cover_output(&scanned, "_framed") {
            Ok(paths) => paths,
            Err(outcome) => return outcome,
        };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .map(absolute)
        .unwrap_or(default_out);
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    if scanned.last_of(&["--at"]).is_some() || scanned.last_of(&["--duration"]).is_some() {
        let at_sec = match scanned.last_of(&["--at"]) {
            Some(text) => match parse_seconds(text) {
                Ok(val) => val,
                Err(out) => return out,
            },
            None => 0.0,
        };
        let duration_sec = match scanned.last_of(&["--duration"]) {
            Some(text) => match parse_seconds(text) {
                Ok(val) if val > 0.0 => val,
                Ok(_) => return Outcome::error("--duration 必须大于 0"),
                Err(out) => return out,
            },
            None => 2.0,
        };
        return match studio::insert_image_at(
            &runner,
            &absolute_input,
            &absolute_cover,
            &output_path,
            at_sec,
            duration_sec,
            &engine_logger(hooks),
        ) {
            Ok(result) => Outcome::success_json(&result.to_json()),
            Err(engine_err) => engine_failure(engine_err),
        };
    }
    // 缺省 --front；两个都给了以后出现的为准
    let position = scanned
        .boolean_flags_seen
        .iter()
        .rev()
        .find_map(|flag| flag.strip_prefix("--"))
        .unwrap_or("front");
    match extras::insert_frame(
        &runner,
        &absolute_input,
        &absolute_cover,
        &output_path,
        position,
        &engine_logger(hooks),
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    }
}

/// `media clip <视频> --seconds-from 起始秒 --seconds-to 结束秒 [--frame-from N --frame-to M] [--copy]`：帧精确截取或无损快剪
pub fn run_clip(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--seconds-from", "--seconds-from 缺少值（秒）"),
            ("--from", "--seconds-from 缺少值（秒）"),
            ("--start", "--start 缺少值（秒或 HH:MM:SS）"),
            ("--seconds-to", "--seconds-to 缺少值（秒）"),
            ("--to", "--seconds-to 缺少值（秒）"),
            ("--end", "--end 缺少值（秒或 HH:MM:SS）"),
            ("--frame-from", "--frame-from 缺少值（帧号）"),
            ("--frame-to", "--frame-to 缺少值（帧号，不含）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &["--copy"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    // 时间模式：起点 0 起，终点必须 > 0；给了帧号就以帧号为准
    let mut start_time = scanned.last_valid(
        &["--seconds-from", "--from", "--start"],
        0.0,
        parse_non_negative,
    );
    let mut end_time = scanned.last_valid(
        &["--seconds-to", "--to", "--end"],
        0.0,
        parse_positive,
    );
    let frame_from = scanned.last_valid(&["--frame-from"], NO_FRAME, parse_frame_from);
    let frame_to = scanned.last_valid(&["--frame-to"], NO_FRAME, parse_frame_to);
    // 帧号模式：换算秒（要用帧率，先探测）。视频还没给就按用法报（Go 在这里空指针崩溃）
    if frame_from >= 0 || frame_to >= 0 {
        if scanned.positional.is_empty() {
            return Outcome::error(CLIP_USAGE);
        }
        let probed_input = absolute(&scanned.positional[0]);
        if !path_exists(&probed_input) {
            return missing_path(&probed_input);
        }
        let runner = match current_runner() {
            Ok(runner) => runner,
            Err(outcome) => return outcome,
        };
        let report = match commands::info(&runner, &probed_input) {
            Ok(report) => report,
            Err(engine_err) => return engine_failure(engine_err),
        };
        let fps = report.video.as_ref().map_or(0.0, |video| video.fps);
        // 起点缺省第 0 帧；终点缺省起点的下一帧
        let (start, end) =
            extras::frame_window(frame_from.max(0), (frame_to >= 0).then_some(frame_to), fps);
        start_time = start;
        end_time = end;
    }
    if scanned.positional.is_empty() || start_time < 0.0 || end_time <= start_time {
        return Outcome::error(CLIP_USAGE);
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    // 缺省输出：同目录 `<名>_起-止s.<扩展名>`
    let output_path = match scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
    {
        Some(output) => absolute(output),
        None => sibling_output(
            &absolute_input,
            &format!("_{start_time:.1}-{end_time:.1}s"),
            gopath::ext(&absolute_input),
        ),
    };
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    if scanned.has("--copy") {
        return match studio::clip_copy(
            &runner,
            &absolute_input,
            &output_path,
            start_time,
            end_time,
            &engine_logger(hooks),
        ) {
            Ok(result) => Outcome::success_json(&result.to_json()),
            Err(engine_err) => engine_failure(engine_err),
        };
    }
    match extras::clip(
        &runner,
        &absolute_input,
        &output_path,
        start_time,
        end_time,
        &engine_logger(hooks),
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    }
}

/// `media merge <视频1> <视频2> [视频3...] --output 路径 [--reference 基准]`：拼接（基准定分辨率 / 编码）
pub fn run_merge(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--reference", "--reference 缺少值（基准视频路径）"),
            ("--ref", "--reference 缺少值（基准视频路径）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    let (inputs, output_path): (&[String], String) =
        if let Some(explicit_out) = scanned.last_of(&["--output", "-o"]) {
            if scanned.positional.len() < 2 {
                return Outcome::error(MERGE_USAGE);
            }
            (&scanned.positional[..], absolute(explicit_out))
        } else {
            // 至少 2 个输入 + 1 个输出（最后一个位置参数）
            if scanned.positional.len() < 3 {
                return Outcome::error(MERGE_USAGE);
            }
            let (ins, outs) = scanned.positional.split_at(scanned.positional.len() - 1);
            (ins, absolute(&outs[0]))
        };
    let mut absolute_inputs = Vec::with_capacity(inputs.len());
    for input_path in inputs {
        let absolute_path = absolute(input_path);
        if !path_exists(&absolute_path) {
            return Outcome::error(format!("视频不存在：{absolute_path}"));
        }
        absolute_inputs.push(absolute_path);
    }
    let reference_path = scanned
        .last_of(&["--reference", "--ref"])
        .map(absolute)
        .unwrap_or_default();
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match extras::merge(
        &runner,
        &absolute_inputs,
        &output_path,
        &reference_path,
        &engine_logger(hooks),
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    }
}

/// `media speed <视频> --factor 1.5 [--pitch-match]`：调整播放速度
pub fn run_speed(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--factor", "--factor 缺少值（如 1.5 / 0.8）"),
            ("--speed", "--factor 缺少值（如 1.5 / 0.8）"),
        ],
        &["--pitch-match"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    let factor = match scanned.last_of(&["--factor", "--speed"]) {
        Some(text) => match parse_speed_factor(text) {
            Ok(factor) => factor,
            Err(outcome) => return outcome,
        },
        None => 0.0,
    };
    if factor == 0.0 || scanned.positional.is_empty() {
        return Outcome::error(SPEED_USAGE);
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    // 布尔旗标：出现 = 音调跟随速度；缺省保音调
    let pitch_mode = if scanned.has("--pitch-match") {
        "shift"
    } else {
        "preserve"
    };
    // 缺省输出名：`<基名>_<倍率>x.<扩展名>`
    let output_path = match scanned.positional.get(1) {
        Some(output) => absolute(output),
        None => sibling_output(
            &absolute_input,
            &format!("_{}x", speed_text(factor)),
            gopath::ext(&absolute_input),
        ),
    };
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match extras::change_speed(
        &runner,
        &absolute_input,
        &output_path,
        factor,
        pitch_mode,
        &engine_logger(hooks),
    ) {
        Ok(result) => Outcome::success_json(&result.to_json()),
        Err(engine_err) => engine_failure(engine_err),
    }
}

/// `media hwaccel`：探测内置 FFmpeg 可用的 GPU 硬件编码器
pub fn run_hwaccel(_command_args: &[String]) -> Outcome {
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    let report = studio::probe_hwaccel(&runner);
    Outcome::success_json(&report.to_json())
}

/// `media gif <视频> [输出.gif] [--fps 12] [--width 480] [--from 0] [--to 10]`
pub fn run_gif(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--fps", "--fps 缺少值（如 12）"),
            ("--width", "--width 缺少值（如 480）"),
            ("--from", "--from 缺少值（起始秒）"),
            ("--start", "--start 缺少值（起始秒）"),
            ("--to", "--to 缺少值（结束秒）"),
            ("--end", "--end 缺少值（结束秒）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error("用法: media gif <视频> [输出.gif] [--fps 12] [--width 480] [--from 0] [--to 10]");
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "", ".gif"));
    let fps = scanned
        .last_of(&["--fps"])
        .and_then(|val| val.trim().parse::<f64>().ok())
        .filter(|val| val.is_finite() && *val > 0.0)
        .unwrap_or(12.0);
    let width = scanned
        .last_of(&["--width"])
        .and_then(|val| val.trim().parse::<i64>().ok())
        .unwrap_or(480);
    let from_sec = match scanned.last_of(&["--from", "--start"]) {
        Some(text) => Some(match parse_seconds(text) {
            Ok(v) => v,
            Err(out) => return out,
        }),
        None => None,
    };
    let to_sec = match scanned.last_of(&["--to", "--end"]) {
        Some(text) => Some(match parse_seconds(text) {
            Ok(v) => v,
            Err(out) => return out,
        }),
        None => None,
    };
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::video_to_gif(
        &runner,
        &absolute_input,
        &output_path,
        fps,
        width,
        from_sec,
        to_sec,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media crop <视频> [输出] --x N --y N --width W --height H`
pub fn run_crop(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--x", "--x 缺少值"),
            ("--y", "--y 缺少值"),
            ("--width", "--width 缺少值"),
            ("--height", "--height 缺少值"),
            ("--output", "--output 缺少值"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error("用法: media crop <视频> [输出] --x N --y N --width W --height H");
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let x = scanned.last_of(&["--x"]).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let y = scanned.last_of(&["--y"]).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let Some(width) = scanned.last_of(&["--width"]).and_then(|v| v.parse::<u32>().ok()) else {
        return Outcome::error("--width 需正整数");
    };
    let Some(height) = scanned.last_of(&["--height"]).and_then(|v| v.parse::<u32>().ok()) else {
        return Outcome::error("--height 需正整数");
    };
    let output_path = scanned
        .last_of(&["--output"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_crop", gopath::ext(&absolute_input)));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::crop_video(
        &runner,
        &absolute_input,
        &output_path,
        x,
        y,
        width,
        height,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// 解析单个 `--box x,y,w,h[,from,to]` 去水印区域规格
fn parse_delogo_box(spec: &str) -> Result<DelogoRegion, Outcome> {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    if parts.len() < 4 || parts.len() > 6 {
        return Err(Outcome::error(format!(
            "--box 需 x,y,w,h[,from,to] 格式，收到: {spec}"
        )));
    }
    let parse_u32 = |s: &str, name: &str| {
        s.parse::<u32>()
            .map_err(|_| Outcome::error(format!("--box {name} 需非负整数，收到: {s}")))
    };
    let x = parse_u32(parts[0], "x")?;
    let y = parse_u32(parts[1], "y")?;
    let width = parse_u32(parts[2], "w")?;
    let height = parse_u32(parts[3], "h")?;
    let from_sec = match parts.get(4).copied().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_seconds(s)?),
        None => None,
    };
    let to_sec = match parts.get(5).copied().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_seconds(s)?),
        None => None,
    };
    Ok(DelogoRegion {
        x,
        y,
        width,
        height,
        from_sec,
        to_sec,
    })
}

/// `media delogo <视频> [输出] (--box x,y,w,h[,from,to]... | --x N --y N --width W --height H [--from S] [--to E]) [--mode delogo|blur] [--blur-radius PX]`
pub fn run_delogo(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--box", "--box 缺少值（x,y,w,h[,from,to]）"),
            ("--x", "--x 缺少值"),
            ("--y", "--y 缺少值"),
            ("--width", "--width 缺少值"),
            ("--height", "--height 缺少值"),
            ("--mode", "--mode 缺少值（delogo|blur）"),
            ("--blur-radius", "--blur-radius 缺少值（模糊像素半径，如 12）"),
            ("--radius", "--radius 缺少值（模糊像素半径，如 12）"),
            ("--from", "--from 缺少值（秒）"),
            ("--start", "--start 缺少值（秒）"),
            ("--to", "--to 缺少值（秒）"),
            ("--end", "--end 缺少值（秒）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media delogo <视频> [输出] (--box x,y,w,h[,from,to] | --x N --y N --width W --height H) [--mode delogo|blur] [--blur-radius PX] [--from S] [--to E]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let mut regions: Vec<DelogoRegion> = Vec::new();
    for (flag, value) in &scanned.values {
        if *flag == "--box" {
            match parse_delogo_box(value) {
                Ok(region) => regions.push(region),
                Err(outcome) => return outcome,
            }
        }
    }
    if regions.is_empty() {
        let x = scanned.last_of(&["--x"]).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let y = scanned.last_of(&["--y"]).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let Some(width) = scanned.last_of(&["--width"]).and_then(|v| v.parse::<u32>().ok()) else {
            return Outcome::error("--width 需正整数（或使用 --box x,y,w,h）");
        };
        let Some(height) = scanned.last_of(&["--height"]).and_then(|v| v.parse::<u32>().ok()) else {
            return Outcome::error("--height 需正整数（或使用 --box x,y,w,h）");
        };
        let from_sec = match scanned.last_of(&["--from", "--start"]) {
            Some(text) => Some(match parse_seconds(text) {
                Ok(v) => v,
                Err(out) => return out,
            }),
            None => None,
        };
        let to_sec = match scanned.last_of(&["--to", "--end"]) {
            Some(text) => Some(match parse_seconds(text) {
                Ok(v) => v,
                Err(out) => return out,
            }),
            None => None,
        };
        regions.push(DelogoRegion {
            x,
            y,
            width,
            height,
            from_sec,
            to_sec,
        });
    }
    let mode = match scanned.last_of(&["--mode"]).unwrap_or("delogo").to_ascii_lowercase().as_str() {
        "blur" | "mosaic" => DelogoMode::Blur,
        _ => DelogoMode::Delogo,
    };
    let blur_radius = match scanned.last_of(&["--blur-radius", "--radius"]) {
        Some(raw) => match raw.trim().parse::<u32>() {
            Ok(px) if (1..=120).contains(&px) => Some(px),
            _ => {
                return Outcome::error(format!(
                    "--blur-radius 需 1-120 的整数像素，收到: {raw}"
                ));
            }
        },
        None => None,
    };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_delogo", gopath::ext(&absolute_input)));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::delogo_video_regions(
        &runner,
        &absolute_input,
        &output_path,
        mode,
        &regions,
        blur_radius,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media watermark <视频> --image <水印图> [--output 路径] [--position bottom-right] [--opacity 75] [--scale 18] [--margin 24] [--from S] [--to E]`
pub fn run_watermark(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--image", "--image 缺少值（水印图路径）"),
            ("--position", "--position 缺少值"),
            ("--opacity", "--opacity 缺少值（1-100）"),
            ("--scale", "--scale 缺少值（0-100）"),
            ("--margin", "--margin 缺少值（像素）"),
            ("--from", "--from 缺少值（起始时间）"),
            ("--start", "--start 缺少值（起始时间）"),
            ("--to", "--to 缺少值（结束时间）"),
            ("--end", "--end 缺少值（结束时间）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media watermark <视频> --image <水印图> [--output 路径] [--position bottom-right] [--opacity 75] [--scale 18] [--margin 24] [--from S] [--to E]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let Some(wm_raw) = scanned.last_of(&["--image"]) else {
        return Outcome::error("需要 --image <水印图片路径>");
    };
    let wm_path = absolute(wm_raw);
    if !path_exists(&wm_path) {
        return Outcome::error(format!("水印图片不存在：{wm_path}"));
    }
    let position = scanned.last_of(&["--position"]).unwrap_or("bottom-right");
    let opacity = scanned
        .last_of(&["--opacity"])
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(75);
    let scale = scanned
        .last_of(&["--scale"])
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(18);
    let margin = scanned
        .last_of(&["--margin"])
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(24);
    let from_sec = match scanned.last_of(&["--from", "--start"]) {
        Some(text) => Some(match parse_seconds(text) {
            Ok(v) => v,
            Err(out) => return out,
        }),
        None => None,
    };
    let to_sec = match scanned.last_of(&["--to", "--end"]) {
        Some(text) => Some(match parse_seconds(text) {
            Ok(v) => v,
            Err(out) => return out,
        }),
        None => None,
    };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_wm", gopath::ext(&absolute_input)));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::watermark_video(
        &runner,
        &absolute_input,
        &wm_path,
        &output_path,
        position,
        opacity,
        scale,
        margin,
        from_sec,
        to_sec,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media subtitle <视频|字幕> [输出] [--subtitle|--sub 字幕.srt] [--mode soft|burn] [--burn] [--track N] [--extract]`
pub fn run_subtitle(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--subtitle", "--subtitle 缺少值（.srt/.ass/.vtt 路径）"),
            ("--sub", "--sub 缺少值（.srt/.ass/.vtt 路径）"),
            ("--mode", "--mode 缺少值（soft|burn|extract）"),
            ("--track", "--track 缺少值（内嵌字幕轨序号，0 起）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &["--burn", "--extract"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media subtitle <视频|字幕> [输出] [--subtitle 字幕.srt] [--mode soft|burn|extract] [--track 0] [--output 路径]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let track_idx = scanned
        .last_of(&["--track"])
        .and_then(|v| v.trim().parse::<usize>().ok());
    let mode_text = scanned.last_of(&["--mode"]).unwrap_or("").to_ascii_lowercase();
    let input_ext = crate::media::preset::container_ext_of(&absolute_input);
    let is_extract = scanned.has("--extract")
        || mode_text == "extract"
        || matches!(input_ext, "srt" | "ass" | "ssa" | "vtt");

    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    if is_extract {
        let output_path = scanned
            .last_of(&["--output", "-o"])
            .or_else(|| scanned.positional.get(1).map(String::as_str))
            .map(absolute)
            .unwrap_or_else(|| sibling_output(&absolute_input, "_sub", ".srt"));
        return match studio::extract_or_convert_subtitle(
            &runner,
            &absolute_input,
            &output_path,
            track_idx.unwrap_or(0),
            &engine_logger(hooks),
        ) {
            Ok(report) => Outcome::success_json(&report.to_json()),
            Err(err) => engine_failure(err),
        };
    }

    let mode = if scanned.has("--burn") || matches!(mode_text.as_str(), "burn" | "hard") {
        SubtitleMode::Burn
    } else {
        SubtitleMode::Soft
    };
    let explicit_sub = scanned.last_of(&["--subtitle", "--sub"]).map(absolute);
    let subtitle_path = if let Some(sub) = explicit_sub {
        if !path_exists(&sub) {
            return Outcome::error(format!("字幕文件不存在：{sub}"));
        }
        Some(sub)
    } else if mode == SubtitleMode::Burn && track_idx.is_some() {
        None
    } else {
        match studio::find_companion_subtitle(&absolute_input) {
            Some(found) => Some(found),
            None => {
                return Outcome::error(
                    "未指定 --subtitle，且同目录未找到同名 .srt/.ass/.vtt 字幕文件（若要烧录内嵌字幕请加 --track 0 --burn）",
                );
            }
        }
    };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_sub", gopath::ext(&absolute_input)));
    match studio::subtitle_video(
        &runner,
        &absolute_input,
        subtitle_path.as_deref(),
        track_idx,
        &output_path,
        mode,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media demux <视频> [--output-dir 目录]`：无损分离视频/音频/字幕流
pub fn run_demux(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(command_args, &[("--output-dir", "--output-dir 缺少值")], &[]) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error("用法: media demux <视频> [--output-dir 目录]");
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let output_dir = scanned
        .last_of(&["--output-dir"])
        .map(absolute)
        .unwrap_or_default();
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::demux_streams(&runner, &absolute_input, &output_dir, &engine_logger(hooks)) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media split <媒体> (--count N | --duration 秒 | --size 大小) [--output-dir 目录] [--reencode]`
pub fn run_split(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--count", "--count 缺少值（段数，>=2）"),
            ("--duration", "--duration 缺少值（每段秒数，如 60）"),
            ("--size", "--size 缺少值（每段目标体积，如 50MB）"),
            ("--output-dir", "--output-dir 缺少值"),
        ],
        &["--reencode"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media split <媒体> (--count N | --duration 秒 | --size 50MB) [--output-dir 目录] [--reencode]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let spec = if let Some(count_text) = scanned.last_of(&["--count"]) {
        match count_text.trim().parse::<usize>() {
            Ok(n) if n >= 2 => SplitSpec::ByCount(n),
            _ => return Outcome::error(format!("--count 需 >=2 的整数，收到: {count_text}")),
        }
    } else if let Some(dur_text) = scanned.last_of(&["--duration"]) {
        match parse_seconds(dur_text) {
            Ok(sec) if sec > 0.0 => SplitSpec::ByDurationSeconds(sec),
            Ok(_) => return Outcome::error("--duration 必须大于 0"),
            Err(out) => return out,
        }
    } else if let Some(size_text) = scanned.last_of(&["--size"]) {
        match crate::media::plan::resolve_target_bytes(size_text, 0) {
            Ok(bytes) => SplitSpec::BySizeBytes(bytes),
            Err(err) => return Outcome::error(err),
        }
    } else {
        return Outcome::error("请指定分割方式：--count N / --duration 秒 / --size 体积");
    };
    let output_dir = scanned
        .last_of(&["--output-dir"])
        .map(absolute)
        .unwrap_or_default();
    let copy_mode = !scanned.has("--reencode");
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::split_media(
        &runner,
        &absolute_input,
        &output_dir,
        spec,
        copy_mode,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media mux <视频> [--mode mute|replace|bgm] [--audio 音频] [--orig-vol 1.0] [--bgm-vol 0.4] [--output 路径]`
pub fn run_mux(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--mode", "--mode 缺少值（mute|replace|bgm）"),
            ("--audio", "--audio 缺少值（音频路径）"),
            ("--orig-vol", "--orig-vol 缺少值（原声倍率，如 1.0）"),
            ("--orig-volume", "--orig-volume 缺少值（原声倍率，如 1.0）"),
            ("--bgm-vol", "--bgm-vol 缺少值（配乐倍率，如 0.4）"),
            ("--bgm-volume", "--bgm-volume 缺少值（配乐倍率，如 0.4）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &[],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media mux <视频> [--mode mute|replace|bgm] [--audio 音频] [--orig-vol 1.0] [--bgm-vol 0.4] [--output 路径]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let mode = match scanned.last_of(&["--mode"]).unwrap_or("replace").to_ascii_lowercase().as_str() {
        "mute" => MuxMode::Mute,
        "bgm" | "mix" => MuxMode::MixBgm,
        _ => MuxMode::Replace,
    };
    let audio_path = scanned.last_of(&["--audio"]).map(absolute);
    if let Some(ref audio) = audio_path
        && !path_exists(audio)
    {
        return Outcome::error(format!("音频文件不存在：{audio}"));
    }
    let orig_vol = scanned
        .last_of(&["--orig-vol", "--orig-volume"])
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(1.0);
    let bgm_vol = scanned
        .last_of(&["--bgm-vol", "--bgm-volume"])
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.35);
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_mux", gopath::ext(&absolute_input)));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::mux_video(
        &runner,
        &absolute_input,
        audio_path.as_deref(),
        &output_path,
        mode,
        orig_vol,
        bgm_vol,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media filter <视频> [输出] [--reverse] [--deinterlace] [--denoise] [--grayscale] [--stabilize] [--pad 16:9|9:16|1920x1080[:color]] [--fade-in S] [--fade-out S] [--brightness -1..1] [--contrast 0..2] [--saturation 0..3]`
pub fn run_filter(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--pad", "--pad 缺少值（如 16:9 / 9:16 / 1920x1080[:black]）"),
            ("--fade-in", "--fade-in 缺少值（秒）"),
            ("--fade-out", "--fade-out 缺少值（秒）"),
            ("--brightness", "--brightness 缺少值（-1.0..1.0）"),
            ("--contrast", "--contrast 缺少值（0.0..2.0）"),
            ("--saturation", "--saturation 缺少值（0.0..3.0）"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &["--reverse", "--deinterlace", "--denoise", "--grayscale", "--stabilize"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media filter <视频> [输出] [--reverse] [--deinterlace] [--denoise] [--grayscale] [--stabilize] [--pad 16:9] [--fade-in 1.5] [--fade-out 1.5]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let opts = VideoFilterOptions {
        reverse: scanned.has("--reverse"),
        deinterlace: scanned.has("--deinterlace"),
        denoise: scanned.has("--denoise"),
        grayscale: scanned.has("--grayscale"),
        stabilize: scanned.has("--stabilize"),
        pad_spec: scanned.last_of(&["--pad"]).map(str::to_string),
        fade_in: scanned
            .last_of(&["--fade-in"])
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0),
        fade_out: scanned
            .last_of(&["--fade-out"])
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0),
        brightness: scanned
            .last_of(&["--brightness"])
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0),
        contrast: scanned
            .last_of(&["--contrast"])
            .and_then(|v| v.parse::<f64>().ok()),
        saturation: scanned
            .last_of(&["--saturation"])
            .and_then(|v| v.parse::<f64>().ok()),
    };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_fx", gopath::ext(&absolute_input)));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::filter_video(
        &runner,
        &absolute_input,
        &output_path,
        &opts,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

/// `media metadata <媒体> [输出] [--title ...] [--artist ...] [--album ...] [--year ...] [--genre ...] [--comment ...] [--track ...] [--encoder ...] [--strip-all]`
pub fn run_metadata(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan(
        command_args,
        &[
            ("--title", "--title 缺少值"),
            ("--artist", "--artist 缺少值"),
            ("--album", "--album 缺少值"),
            ("--year", "--year 缺少值"),
            ("--genre", "--genre 缺少值"),
            ("--comment", "--comment 缺少值"),
            ("--track", "--track 缺少值"),
            ("--encoder", "--encoder 缺少值"),
            ("--output", "--output 缺少值"),
            ("-o", "--output 缺少值"),
        ],
        &["--strip-all"],
    ) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(
            "用法: media metadata <媒体> [输出] [--title 标题] [--artist 作者] [--album 专辑] [--year 年份] [--genre 流派] [--comment 备注] [--track 曲号] [--encoder 编码工具] [--strip-all]",
        );
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let opts = MetadataOptions {
        title: scanned.last_of(&["--title"]).map(str::to_string),
        artist: scanned.last_of(&["--artist"]).map(str::to_string),
        album: scanned.last_of(&["--album"]).map(str::to_string),
        year: scanned.last_of(&["--year"]).map(str::to_string),
        genre: scanned.last_of(&["--genre"]).map(str::to_string),
        comment: scanned.last_of(&["--comment"]).map(str::to_string),
        track: scanned.last_of(&["--track"]).map(str::to_string),
        encoder: scanned.last_of(&["--encoder"]).map(str::to_string),
        strip_all: scanned.has("--strip-all"),
    };
    let output_path = scanned
        .last_of(&["--output", "-o"])
        .or_else(|| scanned.positional.get(1).map(String::as_str))
        .map(absolute)
        .unwrap_or_else(|| sibling_output(&absolute_input, "_meta", gopath::ext(&absolute_input)));
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    match studio::edit_metadata(
        &runner,
        &absolute_input,
        &output_path,
        &opts,
        &engine_logger(hooks),
    ) {
        Ok(report) => Outcome::success_json(&report.to_json()),
        Err(err) => engine_failure(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失败信封的原文（去掉尾换行）
    fn error_text(outcome: Outcome) -> String {
        String::from_utf8_lossy(&outcome.stdout)
            .trim_end()
            .to_string()
    }

    /// 时间规格：`5.5` / `10s` / 带空白；非法值、负数、大写 S 报「无效时间格式」
    #[test]
    fn seconds_spec_forms() {
        assert_eq!(parse_seconds("5.5").unwrap(), 5.5);
        assert_eq!(parse_seconds(" 10s ").unwrap(), 10.0);
        assert_eq!(parse_seconds("0").unwrap(), 0.0);
        assert_eq!(
            error_text(parse_seconds("abc").unwrap_err()),
            "{\"is_success\":false,\"error_info\":\"无效时间格式: abc\"}"
        );
        assert_eq!(parse_seconds("10S").unwrap_err().exit_code, 1);
        assert_eq!(parse_seconds("-5").unwrap_err().exit_code, 1);
        assert_eq!(parse_seconds("s").unwrap_err().exit_code, 1);
    }

    /// 倍率：(0, 10] 之外报错；缺省输出名里快放一位小数、其余两位
    #[test]
    fn speed_factor_and_output_text() {
        assert_eq!(parse_speed_factor("1.5").unwrap(), 1.5);
        assert_eq!(parse_speed_factor("10").unwrap(), 10.0);
        assert_eq!(
            error_text(parse_speed_factor("11").unwrap_err()),
            "{\"is_success\":false,\"error_info\":\"--factor 需 0.1-10 的正数，收到: 11\"}"
        );
        assert_eq!(parse_speed_factor("0").unwrap_err().exit_code, 1);
        assert_eq!(speed_text(1.5), "1.5");
        assert_eq!(speed_text(2.0), "2.0");
        assert_eq!(speed_text(0.8), "0.80");
        assert_eq!(speed_text(1.0), "1.00");
    }

    /// 缺省产物名：同目录、同名加中缀、扩展名照给
    #[test]
    fn sibling_output_name() {
        assert_eq!(
            sibling_output("/in/a.mp4", "_cover", ".mp4"),
            "/in/a_cover.mp4"
        );
        assert_eq!(
            sibling_output("/in/a.mp4", "_shot", ".png"),
            "/in/a_shot.png"
        );
        assert_eq!(
            sibling_output("/in/dir/a", "_framed", ".mkv"),
            "/in/dir/a_framed.mkv"
        );
    }

    /// `last_valid`：非法值不覆盖之前给出的合法值；别名组按出现顺序取最后一个合法的
    #[test]
    fn last_valid_value_wins() {
        let flags = [("--count", "缺少"), ("--times", "缺少")];
        let args = ["--count", "5", "--count", "abc", "--count", "7"].map(String::from);
        let scanned = scan(&args, &flags, &[]).unwrap();
        assert_eq!(scanned.last_valid(&["--count"], 0, parse_positive_count), 7);
        let args = ["--count", "5", "--count", "abc"].map(String::from);
        let scanned = scan(&args, &flags, &[]).unwrap();
        assert_eq!(scanned.last_valid(&["--count"], 0, parse_positive_count), 5);
        let args = ["--count", "0", "--count", "-3"].map(String::from);
        let scanned = scan(&args, &flags, &[]).unwrap();
        assert_eq!(scanned.last_valid(&["--count"], 0, parse_positive_count), 0);
    }

    /// 扫参数：位置参数照顺序、布尔旗标、缺值文案、别名取最后一次
    #[test]
    fn scan_shapes() {
        let flags = [
            ("--factor", "--factor 缺少值"),
            ("--speed", "--factor 缺少值"),
        ];
        let args = [
            "in.mp4",
            "--speed",
            "2",
            "--factor",
            "1.5",
            "out.mp4",
            "--pitch-match",
        ]
        .map(String::from);
        let scanned = scan(&args, &flags, &["--pitch-match"]).unwrap();
        assert_eq!(
            scanned.positional,
            ["in.mp4", "out.mp4"].map(String::from).to_vec()
        );
        assert_eq!(scanned.last_of(&["--factor", "--speed"]), Some("1.5"));
        assert_eq!(scanned.last_of(&["--speed"]), Some("2"));
        assert!(scanned.has("--pitch-match"));

        let args = ["--factor"].map(String::from);
        let outcome = scan(&args, &flags, &[]).unwrap_err();
        assert_eq!(outcome.exit_code, 1);
        assert!(error_text(outcome).contains("--factor 缺少值"));
    }
}
