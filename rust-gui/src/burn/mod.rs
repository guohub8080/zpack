//! 刻录光盘页：把文件、文件夹或现成的镜像写进光盘。
//!
//! - [`plan`]：出参计划（清单收不收、刻录机、给引擎的参数、完成摘要）——纯函数，单测守着
//! - [`state`]：清单、刻录机与各项参数
//! - [`view`]：画面

pub mod plan;
pub mod state;
pub mod view;

pub use state::BurnState;
