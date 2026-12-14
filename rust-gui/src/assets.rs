//! 随二进制走的资源：字体。
//!
//! `assets!()` 只把文件登记进清单——`nsh run` 负责伺服、`nsh package` 负责拷贝，字节并不进
//! 二进制。`cargo run` 编出来的程序没人伺服这些文件（发布档里连源路径都不留），所以这里另用
//! `include_bytes!` 把字体嵌进来、经 `Root::font` 注册：`cargo run` 与无头测试落到的脸，和
//! `nsh run` / `nsh package` 从清单里登记的是同一批文件。`asset!` 仍用来取家族名——编译期从
//! 文件里读出来，代码里的家族名与文件里的绝不会对不上。
//!
//! 字体由 `scripts/make_fonts.py` 生成：MiSans 是一族四张静态脸（见那个脚本的说明）。

use nsh_core::element::FontAsset;
use nsh_core::prelude::asset;

/// 一张字体脸：家族名（样式里按它引用）和同一个文件的字节。
pub(crate) struct Face {
    /// 它的家族名（`asset!` 编译期从文件里读出来，theme.json 的 `font-sans` / `font-mono` 与它是同一个名字）
    pub(crate) family: &'static str,
    /// 同一个文件的字节，随二进制走。
    pub(crate) data: &'static [u8],
}

// MiSans Z 的四张脸：Regular = wght 450（正文）、Medium = 520、Semibold = 630、Bold = 700。
const MI_SANS_REGULAR: FontAsset = asset!("fonts/MiSansZ-Regular.woff2");
const MI_SANS_REGULAR_DATA: &[u8] = include_bytes!("../assets/fonts/MiSansZ-Regular.woff2");
const MI_SANS_MEDIUM: FontAsset = asset!("fonts/MiSansZ-Medium.woff2");
const MI_SANS_MEDIUM_DATA: &[u8] = include_bytes!("../assets/fonts/MiSansZ-Medium.woff2");
const MI_SANS_SEMIBOLD: FontAsset = asset!("fonts/MiSansZ-Semibold.woff2");
const MI_SANS_SEMIBOLD_DATA: &[u8] = include_bytes!("../assets/fonts/MiSansZ-Semibold.woff2");
const MI_SANS_BOLD: FontAsset = asset!("fonts/MiSansZ-Bold.woff2");
const MI_SANS_BOLD_DATA: &[u8] = include_bytes!("../assets/fonts/MiSansZ-Bold.woff2");

// 等宽：JetBrains Mono 可变字体
const JETBRAINS_MONO: FontAsset = asset!("fonts/JetBrainsMono-VF.woff2");
const JETBRAINS_MONO_DATA: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-VF.woff2");

/// 全部字体脸，`root()` 逐张注册。
pub(crate) const FACES: &[Face] = &[
    Face {
        family: MI_SANS_REGULAR.family,
        data: MI_SANS_REGULAR_DATA,
    },
    Face {
        family: MI_SANS_MEDIUM.family,
        data: MI_SANS_MEDIUM_DATA,
    },
    Face {
        family: MI_SANS_SEMIBOLD.family,
        data: MI_SANS_SEMIBOLD_DATA,
    },
    Face {
        family: MI_SANS_BOLD.family,
        data: MI_SANS_BOLD_DATA,
    },
    Face {
        family: JETBRAINS_MONO.family,
        data: JETBRAINS_MONO_DATA,
    },
];

/// 等宽那张脸（[`FACES`] 的末位）
const MONO_FACE: &Face = &FACES[4];

/// 等宽字体家族（theme.json 的 `font-mono`）。
pub(crate) const MONO: &str = MONO_FACE.family;
