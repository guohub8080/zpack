//! zpack 资源管理器右键菜单的纯逻辑层（工单 rightclick-002）。
//!
//! 这里只有不碰界面的规则与协议，外壳扩展 DLL 与任务宿主共用，逐条对齐 `ui/right-click/macos/`：
//! - [`menu`]：把 `zpack suggest` 的推荐计划变成菜单条目（对应 `FinderSync.swift` 的 `populateSubmenu`）
//! - [`suggest`]：单次调用 `zpack suggest -- <paths...>`，带超时（对应 `fetchSuggestPlan`）
//! - [`job`]：扩展 → 宿主的任务文件（snake_case，对应 `zpack-job.json`）
//! - [`intent`]：宿主 → 桌面壳的收件箱文件与启动参数（camelCase，对应 `openMainApp`）
//! - [`outputs`]：直接执行任务的输出路径防覆盖与工作目录（对应 `prepareCliArguments`）
//! - [`registration`]：注册表键表（纯数据；写入在宿主）
//! - [`summary`]：执行结果 → 进度窗上的标题与正文（对应 `buildResultSummary`）
//! - [`paths`]：固定目录与文件名，一律 `Path` 拼接
//! - [`fsutil`]：原子落盘
//! - [`windows`]（仅 Windows）：注册表读写与安装目录发现
//!
//! 分层铁律：不链接 `rust-core`，一切经 zpack CLI 二进制契约。

pub mod fsutil;
pub mod intent;
pub mod job;
pub mod menu;
pub mod outputs;
pub mod paths;
pub mod registration;
pub mod summary;
pub mod suggest;
#[cfg(windows)]
pub mod windows;

/// 固定应用名（与 CLI 契约层 `APP_NAME` 同值；本 crate 不链接 rust-core，就地定义）
pub const APP_NAME: &str = "zpack";

/// 外壳扩展的 CLSID：本工单新铸，一经注册不得更改（改了资源管理器就找不到旧注册）
pub const SHELL_EXTENSION_CLSID: &str = "{4AA070E5-55C2-4C37-90E0-BAB2437AA1A3}";
