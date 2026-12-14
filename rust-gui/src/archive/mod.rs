//! 归档浏览：不解压看一个归档里有什么，逐条校验它完不完整。
//!
//! - [`plan`]：出参计划（`list` / `test` 的回读、给引擎的参数、清单的次序 / 筛选 / 封顶）——纯函数，单测守着
//! - [`state`]：选定的归档、内容清单、校验结论、密码与筛选词
//! - [`view`]：画面

pub mod plan;
pub mod state;
pub mod view;

pub use state::ArchiveState;
