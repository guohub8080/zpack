//! 还没接刻录引擎的平台（Windows 要走系统的 IMAPI2 接口）：如实报暂不支持。
//!
//! 镜像制作那一半（[`super::master`]）是纯 Rust 的、哪个平台都能跑；差的只是把镜像写进光盘这一步。
//! 刻录流程先看有没有刻录机，所以这些平台上 `burn` 在做镜像之前就停了。

use super::{BurnDevice, BurnJob, Log};

/// 这个平台不支持刻录的原因（点着平台名）
fn unsupported_reason() -> String {
    format!(
        "暂不支持在 {} 上刻录：把镜像写进光盘要走系统自己的接口（Windows 是 IMAPI2），还没接",
        std::env::consts::OS
    )
}

pub(super) fn list_devices() -> Result<Vec<BurnDevice>, String> {
    Err(unsupported_reason())
}

pub(super) fn burn_image(_job: &BurnJob<'_>, _log: &Log) -> Result<(), String> {
    Err(unsupported_reason())
}
