//! zpack GUI 共享引擎接线层：进程运行器、信封解析、进度解析、路径工具、人读格式与前端校验。
//!
//! 零 UI 框架依赖，同时服务 NSH（`rust-gui`）与 Tauri 2（`gui-tauri/src-tauri`）。

pub mod disc;
pub mod engine;
pub mod filemeta;
pub mod fonts;
pub mod format;
pub mod gifpipe;
pub mod paths;
pub mod validate;
pub mod waveform;
