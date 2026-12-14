//! zpack 的配色：全部读 theme.json（随二进制内嵌，见 `lib.rs`）。页面代码只认这里的名字——
//! 一个角色一个函数，不散写颜色字面量；改主题只改那一个文件。
//!
//! 语义色（背景 / 卡片 / 主色 / 危险色……）是 NSH 的标准令牌，组件库也认它们；带 `zpack-`
//! 前缀的是本应用自己的令牌（悬停三态、侧栏胶囊、水印）。单测守着 theme.json 把它们写全了，
//! 这里的回落只是不让一次漏写在运行期炸掉界面。

use nsh_base::theme;
use nsh_core::prelude::{AdaptiveColor, tokens};

/// theme.json 里属于 zpack 自己的颜色令牌（单测拿它核对一个不少）。
#[cfg(test)]
pub(crate) const ZPACK_TOKENS: &[&str] = &[
    "zpack-surface",
    "zpack-surface-hover",
    "zpack-accent-hover",
    "zpack-accent-pressed",
    "zpack-rail-hover",
    "zpack-rail-pressed",
    "zpack-pill-hover",
    "zpack-pill-pressed",
    "zpack-danger-hover",
    "zpack-danger-pressed",
    "zpack-brand-green",
    "zpack-drop-haze",
];

/// 读一个应用自己的令牌；没有就回落到 `fallback`。
fn own(name: &str, fallback: AdaptiveColor) -> AdaptiveColor {
    tokens().color(name).unwrap_or(fallback)
}

/// 页面底色。
pub(crate) fn background() -> AdaptiveColor {
    theme().background
}

/// 卡片 / 输入框的底色（浅色白、深色比底色亮一档）。
pub(crate) fn surface() -> AdaptiveColor {
    own("zpack-surface", theme().card)
}

/// 悬停时的浅底（幽灵按钮、清单行、下拉选项的选中项）。
pub(crate) fn surface_hover() -> AdaptiveColor {
    own("zpack-surface-hover", theme().accent)
}

/// 正文色。
pub(crate) fn text() -> AdaptiveColor {
    theme().foreground
}

/// 辅助解释行（比正文明显浅一档）。
pub(crate) fn text_muted() -> AdaptiveColor {
    theme().muted_foreground
}

/// 描边与分隔线。
pub(crate) fn border() -> AdaptiveColor {
    theme().border
}

/// 品牌蓝：主按钮、选中态、链接。
pub(crate) fn accent() -> AdaptiveColor {
    theme().primary
}

/// 品牌蓝上的文字。
pub(crate) fn on_accent() -> AdaptiveColor {
    theme().primary_foreground
}

/// 品牌蓝的按下态。
pub(crate) fn accent_pressed() -> AdaptiveColor {
    own("zpack-accent-pressed", theme().sidebar_primary)
}

/// 危险色（删除、失败、取消按钮的描边）。
pub(crate) fn danger() -> AdaptiveColor {
    theme().destructive
}

/// 危险色的悬停底（取消按钮）。
pub(crate) fn danger_hover() -> AdaptiveColor {
    own("zpack-danger-hover", theme().destructive.opacity(0.08))
}

/// 危险色的按下底（取消按钮）。
pub(crate) fn danger_pressed() -> AdaptiveColor {
    own("zpack-danger-pressed", theme().destructive.opacity(0.16))
}

/// 提醒色（警告条的图标与底色）。
pub(crate) fn warning() -> AdaptiveColor {
    theme().color("warning").unwrap_or(theme().primary)
}

/// 成功色（完成的对钩）。
pub(crate) fn success() -> AdaptiveColor {
    theme().color("success").unwrap_or(theme().primary)
}

/// 侧栏整条的底色（比内容区深一档）。
pub(crate) fn rail() -> AdaptiveColor {
    theme().sidebar
}

/// 侧栏导航项的悬停底（正文色 6%）。
pub(crate) fn rail_hover() -> AdaptiveColor {
    own("zpack-rail-hover", theme().foreground.opacity(0.06))
}

/// 侧栏导航项的按下底（正文色 12%）。
pub(crate) fn rail_pressed() -> AdaptiveColor {
    own("zpack-rail-pressed", theme().foreground.opacity(0.12))
}

/// 侧栏选中项的胶囊底（深蓝）。
pub(crate) fn pill() -> AdaptiveColor {
    theme().sidebar_primary
}

/// 选中项悬停时提亮一档的胶囊底。
pub(crate) fn pill_hover() -> AdaptiveColor {
    own("zpack-pill-hover", theme().sidebar_accent)
}

/// 选中项按下的胶囊底。
pub(crate) fn pill_pressed() -> AdaptiveColor {
    own("zpack-pill-pressed", theme().sidebar_primary)
}

/// 拖入文件时盖在整面上的品牌蓝薄雾。
pub(crate) fn drop_haze() -> AdaptiveColor {
    own("zpack-drop-haze", theme().primary.opacity(0.05))
}
