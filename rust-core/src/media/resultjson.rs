//! 结果 JSON（输出契约）：media 族与 audio 族的成功载荷。键序 = Go 结构体的声明序。
//! 数字与布尔值的零值照出、空字符串省略——`encoding/json/v2` 的口径（Go 结构体上的 `omitempty`
//! 不省零值数字：`"target_bytes":0`、`"already_fit":false` 恒在；`omitzero` 的字段零值才省）。

use crate::contract::json::Json;

use super::model::{ExecResult, StreamAction};

/// media 族结果的数据源
#[derive(Debug, Clone, Copy)]
pub struct MediaResultParts<'a> {
    pub input: &'a str,
    pub output: &'a str,
    pub result: &'a ExecResult,
    /// 操作之前的输入大小（就地压缩时输入已被产物顶替，不能事后去量）
    pub original_bytes: i64,
    /// 压缩目标（不是压缩命令就是 0——字段照样出）
    pub target_bytes: i64,
    pub preset: &'a str,
}

/// audio 族结果的数据源
#[derive(Debug, Clone, Copy)]
pub struct AudioResultParts<'a> {
    pub input: &'a str,
    pub output: &'a str,
    pub result: &'a ExecResult,
    pub original_bytes: i64,
    /// compress：源码率（convert 不出这个字段）
    pub original_bitrate: i64,
    /// 目标码率
    pub bitrate: i64,
    pub sample_rate: i64,
    pub mono: bool,
}

/// 一路流的执行结果：`action`、`codec`（没有就省）、`bitrate`
fn stream_json(action: StreamAction, codec: &str, bitrate: i64) -> Json {
    let mut fields: Vec<(&'static str, Json)> = vec![("action", Json::str(action.as_str()))];
    if !codec.is_empty() {
        fields.push(("codec", Json::str(codec)));
    }
    fields.push(("bitrate", Json::Int(bitrate)));
    Json::object(fields)
}

/// 比值 = 输出 / 原始（输出为空时 0；原始大小取不到按 1 算）
fn ratio_of(original_bytes: i64, output_bytes: i64) -> f64 {
    if output_bytes > 0 {
        output_bytes as f64 / original_bytes.max(1) as f64
    } else {
        0.0
    }
}

fn mode_name(result: &ExecResult) -> &str {
    result.mode.map_or("", |mode| mode.as_str())
}

/// `{"mode","input","output","video","audio","size_bytes","original_size_bytes","ratio","target_bytes",["baked"],["preset"],"already_fit"}`
pub fn media_result_json(parts: &MediaResultParts) -> Json {
    let result = parts.result;
    let mut fields: Vec<(&'static str, Json)> = vec![
        ("mode", Json::str(mode_name(result))),
        ("input", Json::str(parts.input)),
        ("output", Json::str(parts.output)),
        (
            "video",
            stream_json(
                result.video_action,
                &result.video_codec,
                result.video_bitrate,
            ),
        ),
        (
            "audio",
            stream_json(
                result.audio_action,
                &result.audio_codec,
                result.audio_bitrate,
            ),
        ),
        ("size_bytes", Json::Int(result.output_bytes)),
        ("original_size_bytes", Json::Int(parts.original_bytes)),
        (
            "ratio",
            Json::Float(ratio_of(parts.original_bytes, result.output_bytes)),
        ),
        ("target_bytes", Json::Int(parts.target_bytes)),
    ];
    // bake 恒出（无可烤 = `[]`）——字段缺失的歧义比冗余糟；其余命令不出
    if result.mode == Some(super::decide::Mode::Bake) {
        fields.push((
            "baked",
            Json::Array(result.baked.iter().map(Json::str).collect()),
        ));
    }
    if !parts.preset.is_empty() {
        fields.push(("preset", Json::str(parts.preset)));
    }
    fields.push(("already_fit", Json::Bool(result.already_fit)));
    Json::object(fields)
}

/// `{"mode","input","output","audio","size_bytes","original_size_bytes","ratio",["original_bitrate"],["bitrate"],["sample_rate"],["mono"]}`
pub fn audio_result_json(parts: &AudioResultParts) -> Json {
    let result = parts.result;
    let mut fields: Vec<(&'static str, Json)> = vec![
        ("mode", Json::str(mode_name(result))),
        ("input", Json::str(parts.input)),
        ("output", Json::str(parts.output)),
        (
            "audio",
            stream_json(
                result.audio_action,
                &result.audio_codec,
                result.audio_bitrate,
            ),
        ),
        ("size_bytes", Json::Int(result.output_bytes)),
        ("original_size_bytes", Json::Int(parts.original_bytes)),
        (
            "ratio",
            Json::Float(ratio_of(parts.original_bytes, result.output_bytes)),
        ),
    ];
    for (key, value) in [
        ("original_bitrate", parts.original_bitrate),
        ("bitrate", parts.bitrate),
        ("sample_rate", parts.sample_rate),
    ] {
        if value != 0 {
            fields.push((key, Json::Int(value)));
        }
    }
    if parts.mono {
        fields.push(("mono", Json::Bool(true)));
    }
    Json::object(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::decide::Mode;
    use crate::media::model::StreamAction;

    fn result(mode: Option<Mode>) -> ExecResult {
        ExecResult {
            mode,
            video_action: StreamAction::Encode,
            video_codec: "h264".to_string(),
            video_bitrate: 1_500_000,
            audio_action: StreamAction::Copy,
            audio_codec: "aac".to_string(),
            audio_bitrate: 96_000,
            output_bytes: 7_000,
            ..ExecResult::default()
        }
    }

    /// 键序与零值：`target_bytes:0`、`already_fit:false` 恒在，`baked` 只在 bake 出
    #[test]
    fn media_result_shape() {
        let parts = MediaResultParts {
            input: "/in/a.mp4",
            output: "/out/b.mp4",
            result: &result(Some(Mode::Full)),
            original_bytes: 10_000,
            target_bytes: 0,
            preset: "",
        };
        assert_eq!(
            media_result_json(&parts).encode(),
            r#"{"mode":"full","input":"/in/a.mp4","output":"/out/b.mp4","video":{"action":"encode","codec":"h264","bitrate":1500000},"audio":{"action":"copy","codec":"aac","bitrate":96000},"size_bytes":7000,"original_size_bytes":10000,"ratio":0.7,"target_bytes":0,"already_fit":false}"#
        );

        let parts = MediaResultParts {
            result: &result(Some(Mode::Bake)),
            target_bytes: 5_000,
            preset: "discord",
            ..parts
        };
        assert_eq!(
            media_result_json(&parts).encode(),
            r#"{"mode":"bake","input":"/in/a.mp4","output":"/out/b.mp4","video":{"action":"encode","codec":"h264","bitrate":1500000},"audio":{"action":"copy","codec":"aac","bitrate":96000},"size_bytes":7000,"original_size_bytes":10000,"ratio":0.7,"target_bytes":5000,"baked":[],"preset":"discord","already_fit":false}"#
        );
    }

    /// 没有这一路流：`{"action":"none","bitrate":0}`；输出为空比值是 0
    #[test]
    fn absent_streams_and_empty_output() {
        let mut empty = result(Some(Mode::AudioTrack));
        empty.video_action = StreamAction::None;
        empty.video_codec.clear();
        empty.video_bitrate = 0;
        empty.output_bytes = 0;
        let parts = MediaResultParts {
            input: "",
            output: "",
            result: &empty,
            original_bytes: 100,
            target_bytes: 0,
            preset: "",
        };
        assert_eq!(
            media_result_json(&parts).encode(),
            r#"{"mode":"audio-only-output","input":"","output":"","video":{"action":"none","bitrate":0},"audio":{"action":"copy","codec":"aac","bitrate":96000},"size_bytes":0,"original_size_bytes":100,"ratio":0,"target_bytes":0,"already_fit":false}"#
        );
    }

    /// audio 族：零值的可选字段省略（convert 不带码率时只有基本字段）
    #[test]
    fn audio_result_shape() {
        let mut tracked = result(Some(Mode::AudioTrack));
        tracked.audio_action = StreamAction::Encode;
        tracked.audio_codec = "mp3".to_string();
        tracked.audio_bitrate = 64_000;
        let parts = AudioResultParts {
            input: "/in/a.m4a",
            output: "/in/a.m4a",
            result: &tracked,
            original_bytes: 128_000,
            original_bitrate: 128_000,
            bitrate: 64_000,
            sample_rate: 44_100,
            mono: true,
        };
        assert_eq!(
            audio_result_json(&parts).encode(),
            r#"{"mode":"audio-only-output","input":"/in/a.m4a","output":"/in/a.m4a","audio":{"action":"encode","codec":"mp3","bitrate":64000},"size_bytes":7000,"original_size_bytes":128000,"ratio":0.0546875,"original_bitrate":128000,"bitrate":64000,"sample_rate":44100,"mono":true}"#
        );

        let parts = AudioResultParts {
            original_bitrate: 0,
            bitrate: 0,
            sample_rate: 0,
            mono: false,
            ..parts
        };
        assert_eq!(
            audio_result_json(&parts).encode(),
            r#"{"mode":"audio-only-output","input":"/in/a.m4a","output":"/in/a.m4a","audio":{"action":"encode","codec":"mp3","bitrate":64000},"size_bytes":7000,"original_size_bytes":128000,"ratio":0.0546875}"#
        );
    }
}
