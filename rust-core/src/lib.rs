//! rust-core：zpack 的引擎库——CLI 与 GUI 共用的命令实现（GUI 起的是同一个 CLI 的子进程）。
//!
//! - [`contract`]：契约层。`run(argv, hooks)` 是唯一入口，返回「CLI 会打印的字节 + 退出码」；
//!   命令内部不写流、不退出进程。信封编码、旗标语义、帮助文本都在这里定死
//! - [`tools`]：按家族移植过来的命令实现（归档、图片、PDF、媒体……逐个接管 `cli/` 里的 Go 文件）
//! - [`archive`]：归档引擎（zip / tar 系 / 单流压缩 / 7z / rar…… 的读写）
//! - [`image`]：图片引擎（解码 / 编码 / EXIF 定向 / 缩放 / 变换 / 拼接 / 目标体积压缩）
//! - [`burn`]：光盘刻录（镜像制作 + 各平台的刻录机枚举与刻录）
//!
//! 设计与迁移规则见 SPEC.md。

pub mod archive;
pub mod burn;
pub mod contract;
pub mod ebook;
pub mod image;
pub mod media;
pub mod office;
pub mod pdf;
/// 跑外部程序（office 的 soffice / osascript、刻录的 hdiutil / drutil）
pub(crate) mod process;
pub mod rename;
pub mod suggest;
pub mod tools;

/// 构建期注入的版本号：`git rev-parse --short HEAD`（build.rs），与 Go CLI 的 ldflags 注入同源同值。
/// 不在 git 仓库里构建时是 `dev`
pub fn version() -> &'static str {
    option_env!("ZPACK_VERSION").unwrap_or("dev")
}
