//! 压缩台：拖进来的文件与文件夹打成压缩包。
//!
//! - [`plan`]：出参计划（包名、落点、给引擎的参数、完成摘要）——纯函数，单测守着
//! - [`state`]：清单与各项参数
//! - [`view`]：画面

pub mod plan;
pub mod state;
pub mod view;

pub use state::CompressState;
