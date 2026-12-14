//! 解压台：把压缩包解开。拖进来的归档先请引擎体检（格式、文件数、要不要密码），再派给引擎解压。
//!
//! - [`plan`]：出参计划（体检回读、分卷计数、给引擎的参数、完成摘要）——纯函数，单测守着
//! - [`state`]：选定的归档、体检结果、解压位置与密码
//! - [`view`]：画面

pub mod plan;
pub mod state;
pub mod view;

pub use state::ExtractState;
