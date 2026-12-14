//! audio 命令族的 CLI 面：`cli/audio.go` 的移植——格式转换、压缩、元信息。
//! 音频与视频（media）明确分家，共用同一套引擎与决策。
//!
//! 比 Go 多做对的：就地压缩失败不删源文件，`original_size_bytes` 量的是压缩前的大小
//! （Go 在压缩之后才去量，就地压缩时比值恒为 1）；无损格式（WAV / FLAC）给了 `--bitrate` 直说不生效，
//! 无损源压无损产物又没改声道 / 采样率直说压不动（Go 重编一遍、体积不变，照样报成功和一个
//! 没生效的目标码率）。

use super::filecmd::{absolute, missing_path, path_exists};
use super::mediacmd::{file_size, run_info_path};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::media::commands;
use crate::media::decide::audio_only_target_codec;
use crate::media::ffmpeg::BITRATELESS_AUDIO_ENCODERS;
use crate::media::info::InfoStream;
use crate::media::model::Options;
use crate::media::preset::container_ext_of;
use crate::media::resultjson::{AudioResultParts, audio_result_json};
use crate::media::toolprocess::ToolRunner;

const AUDIO_USAGE: &str = "用法: audio convert <输入> <输出.mp3|m4a|flac|wav|ogg|opus> [--bitrate 128k] [--sample-rate 44100] [--mono]\n或: audio compress <输入> [--bitrate 64k] [--mono] [--output 路径]\n或: audio info <输入>";
const CONVERT_USAGE: &str = "用法: audio convert <输入> <输出.mp3|m4a|flac|wav|ogg|opus> [--bitrate 128k] [--sample-rate 44100] [--mono]";
const COMPRESS_USAGE: &str = "用法: audio compress <输入> [--bitrate 64k] [--mono] [--output 路径]\n缺省压到原始 50% 码率；--mono 体积再减半";
const INFO_USAGE: &str = "用法: audio info <音频文件>";

/// `--bitrate` 的上限（k）：`3200k`
const MAX_BITRATE_KBPS: i64 = 3_200;

/// 缺省压缩目标的码率下限：再低语音都糊
const COMPRESS_BITRATE_FLOOR: i64 = 32_000;

/// 采样率的合法区间（Hz）
const SAMPLE_RATE_RANGE: std::ops::RangeInclusive<i64> = 8_000..=192_000;

/// `zpack audio <子命令> [参数]`
pub fn run_audio(command_args: &[String], hooks: &Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "convert" => run_convert(&rest_args, hooks),
        "compress" => run_compress(&rest_args, hooks),
        "info" => run_info_path(&rest_args, INFO_USAGE),
        _ => Outcome::error(AUDIO_USAGE),
    }
}

/// 音频质量旗标的原值（convert / compress 共用）
struct QualityFlags {
    /// `--bitrate` 的原文（报错用）；空 = 没给
    raw_bitrate: String,
    /// `--sample-rate`（Hz；0 = 没给）
    sample_rate: i64,
    /// `--mono`
    mono: bool,
}

/// 扫参数的结果：质量旗标 + 位置参数（`--output` 的值也算位置参数）+ `--quiet`
struct AudioArgs {
    flags: QualityFlags,
    positional: Vec<String>,
    quiet: bool,
}

/// 扫质量旗标与位置参数。未知旗标静默忽略；`--sample-rate` 不是数字当场报错
fn scan_audio_args(command_args: &[String]) -> Result<AudioArgs, Outcome> {
    let mut flags = QualityFlags {
        raw_bitrate: String::new(),
        sample_rate: 0,
        mono: false,
    };
    let mut positional = Vec::new();
    let mut quiet = false;
    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        let arg = command_args[arg_idx].as_str();
        let next = command_args.get(arg_idx + 1).cloned();
        match arg {
            "--bitrate" | "-b" => {
                if let Some(value) = next {
                    flags.raw_bitrate = value;
                    arg_idx += 1;
                }
            }
            "--sample-rate" => {
                if let Some(value) = next {
                    flags.sample_rate = match args::parse_int_strict(&value) {
                        Some(parsed) => parsed,
                        None => {
                            return Err(Outcome::error(format!(
                                "--sample-rate 需数字 Hz（如 44100），收到: {value}"
                            )));
                        }
                    };
                    arg_idx += 1;
                }
            }
            "--mono" => flags.mono = true,
            "--output" | "-o" => {
                if let Some(value) = next {
                    positional.push(value);
                    arg_idx += 1;
                }
            }
            "--quiet" => quiet = true,
            _ if arg.starts_with('-') => {}
            _ => positional.push(arg.to_string()),
        }
        arg_idx += 1;
    }
    Ok(AudioArgs {
        flags,
        positional,
        quiet,
    })
}

impl QualityFlags {
    /// 校验并落位（非法值直接报错）
    fn apply(&self) -> Result<Options, Outcome> {
        let mut bitrate = 0;
        if !self.raw_bitrate.is_empty() {
            bitrate = parse_bitrate_str(&self.raw_bitrate);
            if bitrate <= 0 {
                return Err(Outcome::error(format!(
                    "--bitrate 需如 64k / 128k / 320k，收到: {}",
                    self.raw_bitrate
                )));
            }
        }
        if self.sample_rate != 0 && !SAMPLE_RATE_RANGE.contains(&self.sample_rate) {
            return Err(Outcome::error(format!(
                "--sample-rate 需 8000-192000 Hz，收到: {}",
                self.sample_rate
            )));
        }
        Ok(Options {
            audio_bitrate: bitrate,
            mono: self.mono,
            sample_rate: self.sample_rate,
            ..Options::default()
        })
    }
}

/// `64k` / `128K` / `320` → bps；不在 (0, 3200] 里按 0 算
fn parse_bitrate_str(text: &str) -> i64 {
    let lowered = super::trim_space(&text.to_lowercase());
    let digits = lowered.strip_suffix('k').unwrap_or(&lowered);
    match digits.trim().parse::<i64>() {
        Ok(value) if value > 0 && value <= MAX_BITRATE_KBPS => value * 1_000,
        _ => 0,
    }
}

/// 结果里报实际落地的采样率（`--sample-rate 44100` 给 libopus 会落成 48000）；没重编就报请求值
fn applied_sample_rate(result: &crate::media::model::ExecResult, requested: i64) -> i64 {
    if result.audio_sample_rate > 0 {
        result.audio_sample_rate
    } else {
        requested
    }
}

fn mono_label(mono: bool) -> &'static str {
    if mono { "（单声道）" } else { "" }
}

/// 产物路径指向的音频编码：输出是音频容器（.wav / .flac / .mp3…）才有；视频容器是 None
fn audio_target_of(output: &str) -> Option<&'static str> {
    audio_only_target_codec(container_ext_of(output))
}

/// 给人看的无损格式名：WAV 家（PCM）叫 WAV，其余按编码名
fn lossless_label(output: &str) -> &'static str {
    match audio_target_of(output) {
        Some("flac") => "FLAC",
        _ => "WAV",
    }
}

/// `--bitrate` 落不落地：产物是吃码率的有损编码才是那个数（原样返回）；无损编码（WAV / FLAC）
/// 不吃码率——体积由采样率、位深、声道数定，报一个「目标码率」是编出来的（返回 0）
fn applied_bitrate(output: &str, requested_bitrate: i64) -> i64 {
    let takes_bitrate =
        audio_target_of(output).is_none_or(|codec| !BITRATELESS_AUDIO_ENCODERS.contains(&codec));
    if takes_bitrate { requested_bitrate } else { 0 }
}

/// 按码率压不动的组合（纯逻辑）：产物是无损编码（WAV / FLAC）、源也是同一个编码、又没有真的改
/// 声道或采样率——重编一遍体积不变。`--mono` 只在源不止一个声道时算数；采样率给了、且与源
/// 不同才算动了数据（调高只会更大，那是点名的），源采样率未知时当作可能变了
fn compression_is_pointless(
    target_codec: Option<&str>,
    source: &InfoStream,
    mono: bool,
    sample_rate: i64,
) -> bool {
    let Some(target_codec) = target_codec else {
        return false;
    };
    let mono_shrinks = mono && source.channels > 1;
    let rate_changes =
        sample_rate > 0 && (source.sample_rate <= 0 || sample_rate != source.sample_rate);
    BITRATELESS_AUDIO_ENCODERS.contains(&target_codec)
        && source.codec == target_codec
        && !mono_shrinks
        && !rate_changes
}

/// 压不动的说明：点名产物格式、原因与出路
fn pointless_compression_text(output: &str) -> String {
    let (same_as, way_out) = match audio_target_of(output) {
        Some("flac") => ("FLAC", "要减小体积请用 audio convert 转成 .mp3 或 .m4a"),
        _ => (
            "PCM",
            "要减小体积请用 audio convert 转成 .mp3 或 .m4a；要无损请转成 .flac",
        ),
    };
    format!(
        "{} 是无损格式，按码率压不下去——源与产物都是 {same_as}，又没改声道或采样率，编出来一样大。{way_out}",
        lossless_label(output)
    )
}

fn current_runner() -> Result<ToolRunner, Outcome> {
    ToolRunner::current().map_err(Outcome::error)
}

/// 过程日志的出口：`--quiet` 时静默
fn logger(hooks: &Hooks, quiet: bool) -> impl Fn(String) + '_ {
    move |message| {
        if !quiet {
            hooks.logf(message);
        }
    }
}

/// `audio convert <输入> <输出>`：输入任意可读格式 → 输出由扩展名决定；质量旗标生效
fn run_convert(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan_audio_args(command_args) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.len() != 2 {
        return Outcome::error(CONVERT_USAGE);
    }
    let absolute_input = absolute(&scanned.positional[0]);
    let absolute_output = absolute(&scanned.positional[1]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let options = match scanned.flags.apply() {
        Ok(options) => options,
        Err(outcome) => return outcome,
    };
    // 无损编码（WAV / FLAC）不吃码率：给了 `--bitrate` 引擎只会静默忽略——直说，不装作生效了
    if options.audio_bitrate > 0 && applied_bitrate(&absolute_output, options.audio_bitrate) == 0 {
        return Outcome::error(format!(
            "--bitrate 对无损格式 {} 不生效：它的体积由采样率、位深与声道数决定——去掉这个旗标，或把输出改成 .mp3 / .m4a",
            lossless_label(&absolute_output)
        ));
    }
    let original_bytes = file_size(&absolute_input);
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    let log = logger(hooks, scanned.quiet);
    match commands::convert(&runner, &absolute_input, &absolute_output, &options, &log) {
        Ok(result) => {
            let parts = AudioResultParts {
                input: &absolute_input,
                output: &absolute_output,
                result: &result,
                original_bytes,
                original_bitrate: 0,
                bitrate: options.audio_bitrate,
                sample_rate: applied_sample_rate(&result, options.sample_rate),
                mono: options.mono,
            };
            Outcome::success_json(&audio_result_json(&parts))
        }
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

/// `audio compress <输入>`：缺省压到原始码率 50%（下限 32k）；`--bitrate` 精确指定。
/// 输出缺省就地覆盖
fn run_compress(command_args: &[String], hooks: &Hooks) -> Outcome {
    let scanned = match scan_audio_args(command_args) {
        Ok(scanned) => scanned,
        Err(outcome) => return outcome,
    };
    if scanned.positional.is_empty() {
        return Outcome::error(COMPRESS_USAGE);
    }
    let absolute_input = absolute(&scanned.positional[0]);
    if !path_exists(&absolute_input) {
        return missing_path(&absolute_input);
    }
    let output_path = scanned
        .positional
        .get(1)
        .map(|extra| absolute(extra))
        .unwrap_or_else(|| absolute_input.clone());
    // 就地覆盖时输入会被产物顶替：原始大小得现在量
    let original_bytes = file_size(&absolute_input);
    let runner = match current_runner() {
        Ok(runner) => runner,
        Err(outcome) => return outcome,
    };
    // 探测原始码率 → 缺省目标 = 50%（下限 32k）
    let report = match commands::info(&runner, &absolute_input) {
        Ok(report) => report,
        Err(engine_err) => return Outcome::error(engine_err.to_string()),
    };
    let src_bitrate = report.audio.as_ref().map_or(0, |audio| audio.bitrate);
    let mut options = match scanned.flags.apply() {
        Ok(options) => options,
        Err(outcome) => return outcome,
    };
    let target_bitrate = if options.audio_bitrate > 0 {
        options.audio_bitrate
    } else {
        (src_bitrate / 2).max(COMPRESS_BITRATE_FLOOR)
    };
    if src_bitrate > 0 && target_bitrate >= src_bitrate {
        return Outcome::error(format!(
            "目标码率 {target_bitrate} 不低于原始 {src_bitrate}——无需压缩（要转格式用 audio convert）"
        ));
    }
    options.audio_bitrate = target_bitrate;
    // 无损源压无损产物、又没真改声道 / 采样率：重编一遍体积不变——直说并指路，不报一个假的成功
    if report.audio.as_ref().is_some_and(|audio| {
        compression_is_pointless(
            audio_target_of(&output_path),
            audio,
            options.mono,
            options.sample_rate,
        )
    }) {
        return Outcome::error(pointless_compression_text(&output_path));
    }
    // 这一行不看 `--quiet`（Go 走的是另一条日志通道）。产物是无损编码时码率没落地——不说目标码率
    let takes_bitrate = applied_bitrate(&output_path, target_bitrate) > 0;
    if takes_bitrate {
        hooks.logf(format!(
            "音频压缩: 原始 {src_bitrate} bps → 目标 {target_bitrate} bps{}",
            mono_label(options.mono)
        ));
    } else {
        let source_codec = report
            .audio
            .as_ref()
            .map_or("", |audio| audio.codec.as_str());
        let target_codec = audio_target_of(&output_path).unwrap_or("");
        hooks.logf(format!(
            "音频压缩: {source_codec} → {target_codec}（无损编码，码率由内容定）{}",
            mono_label(options.mono)
        ));
    }
    let log = logger(hooks, scanned.quiet);
    match commands::convert(&runner, &absolute_input, &output_path, &options, &log) {
        Ok(result) => {
            let parts = AudioResultParts {
                input: &absolute_input,
                output: &output_path,
                result: &result,
                original_bytes,
                original_bitrate: src_bitrate,
                // 无损产物没有「目标码率」这回事：不出这个键，不报一个没生效的数
                bitrate: if takes_bitrate { target_bitrate } else { 0 },
                sample_rate: applied_sample_rate(&result, options.sample_rate),
                mono: options.mono,
            };
            Outcome::success_json(&audio_result_json(&parts))
        }
        Err(engine_err) => Outcome::error(engine_err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 压不动的组合：无损源压同一个无损产物、又没真改声道 / 采样率；单声道的源加 `--mono`
    /// 不算改，采样率调高也不算
    #[test]
    fn lossless_to_the_same_lossless_is_pointless() {
        let stereo = InfoStream {
            codec: "pcm_s16le".to_owned(),
            sample_rate: 44_100,
            channels: 2,
            ..InfoStream::default()
        };
        let mono = InfoStream {
            channels: 1,
            ..stereo.clone()
        };
        let wav = Some("pcm_s16le");
        assert!(compression_is_pointless(wav, &stereo, false, 0));
        assert!(
            compression_is_pointless(wav, &mono, true, 44_100),
            "本来就单声道"
        );
        assert!(
            !compression_is_pointless(wav, &stereo, true, 0),
            "并成单声道真变小"
        );
        assert!(
            compression_is_pointless(wav, &stereo, false, 44_100),
            "采样率与源相同：什么都没动"
        );
        assert!(
            !compression_is_pointless(wav, &stereo, false, 22_050),
            "降采样率真变小"
        );
        assert!(
            !compression_is_pointless(wav, &stereo, false, 96_000),
            "调高采样率：变大，但不是空转"
        );
        let twenty_four_bit = InfoStream {
            codec: "pcm_s24le".to_owned(),
            ..stereo.clone()
        };
        assert!(
            !compression_is_pointless(wav, &twenty_four_bit, false, 0),
            "24 位降到 16 位真变小"
        );
        let flac_source = InfoStream {
            codec: "flac".to_owned(),
            ..stereo.clone()
        };
        assert!(compression_is_pointless(
            Some("flac"),
            &flac_source,
            false,
            0
        ));
        // 有损产物压得动；视频容器（没有音频目标编码）不归这里管
        assert!(!compression_is_pointless(Some("mp3"), &stereo, false, 0));
        assert!(!compression_is_pointless(None, &stereo, false, 0));
    }

    /// 码率落不落地：无损产物（WAV / FLAC）不吃码率，有损产物与视频容器照原数
    #[test]
    fn bitrate_lands_only_on_lossy_targets() {
        assert_eq!(applied_bitrate("/tmp/a.mp3", 64_000), 64_000);
        assert_eq!(applied_bitrate("/tmp/a.m4a", 64_000), 64_000);
        assert_eq!(applied_bitrate("/tmp/clip-compressed.mp4", 64_000), 64_000);
        assert_eq!(applied_bitrate("/tmp/a.wav", 64_000), 0);
        assert_eq!(applied_bitrate("/tmp/a.flac", 64_000), 0);
        assert_eq!(lossless_label("/tmp/a.wav"), "WAV");
        assert_eq!(lossless_label("/tmp/a.flac"), "FLAC");
        assert_eq!(
            pointless_compression_text("/tmp/录音-compressed.wav"),
            "WAV 是无损格式，按码率压不下去——源与产物都是 PCM，又没改声道或采样率，编出来一样大。要减小体积请用 audio convert 转成 .mp3 或 .m4a；要无损请转成 .flac"
        );
        assert!(pointless_compression_text("/tmp/a.flac").starts_with("FLAC 是无损格式"));
    }

    /// `64k` / `128K` / `320` → bps；其余按 0
    #[test]
    fn bitrate_text_forms() {
        assert_eq!(parse_bitrate_str("64k"), 64_000);
        assert_eq!(parse_bitrate_str(" 128K "), 128_000);
        assert_eq!(parse_bitrate_str("320"), 320_000);
        assert_eq!(parse_bitrate_str("3200k"), 3_200_000);
        assert_eq!(parse_bitrate_str("3201k"), 0);
        assert_eq!(parse_bitrate_str("0"), 0);
        assert_eq!(parse_bitrate_str("64kb"), 0);
        assert_eq!(parse_bitrate_str("abc"), 0);
    }
}
