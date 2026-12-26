//! 媒体家族（media / audio）：引擎是本二进制自带的官方 FFmpeg——ffmpeg CLI 干活、ffprobe 取流信息，
//! 决策层（尽量无损的瀑布、压缩公式、纸型与码率上限）是 zpack 自己的逻辑。
//!
//! 这里不碰 stdout、不退出进程：错误经 [`crate::archive::EngineError`] 返回，过程提示经 `logf` 回调注入。
//!
//! 两个基础模块的分工：[`ffmpegcli`] 是进程内直调（一个进程只能调一次），[`toolprocess`] 是引擎的调用方式
//! （每次调用起一个子进程）。其余模块是媒体家族本身：`probe` 探测 → `decide` / `plan` / `directives` /
//! `preset` / `transform` / `bake` / `info` 决策（纯逻辑，可单测）→ `ffmpeg` 执行。

pub mod bake;
pub mod commands;
pub mod decide;
pub mod directives;
pub mod extras;
pub mod ffmpeg;
pub mod ffmpegcli;
pub mod hls;
pub mod info;
pub mod model;
pub mod plan;
pub mod preset;
pub mod probe;
pub mod resultjson;
pub mod studio;
pub mod subtitles;
pub mod toolprocess;
pub mod transform;
