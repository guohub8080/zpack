//! 界面整体缩放：按选定档位换算全壳的尺寸与字号，并同步缩放 `nsh-longbridge` 种子令牌。
//!
//! 窗口根用 `dynamic` 订阅 [`signal`]：切档位时重建外壳，所有页面状态留在 context 里不丢；
//! 内部建树直接调 [`sp`] / [`st`] / [`f`]（不额外逐个订阅，避免几百份闭包开销）。

use nsh_core::element::Tokens;
use nsh_core::geometry::{Points, px};
use nsh_core::prelude::*;

use crate::settings::UiScale;

/// `nsh-longbridge` 派生全部控件高度、字号、圆角、内边距与弹层尺寸的种子令牌及基准值（100%）
const SCALED_LENGTH_TOKENS: [(&str, f32); 13] = [
    ("radius", 10.0),
    ("spacing", 4.0),
    ("text-control", 14.0),
    ("control-height", 32.0),
    ("control-height-touch", 40.0),
    ("text-xs", 12.0),
    ("text-sm", 14.0),
    ("text-base", 16.0),
    ("text-lg", 18.0),
    ("textarea-min-height", 32.0),
    ("textarea-padding-y", 5.0),
    ("tabs-list-radius", 8.0),
    ("slider-mark-font-size", 12.0),
];

/// 全局缩放档位信号（窗口根 `dynamic` 订阅它）
pub(crate) fn signal() -> Signal<UiScale> {
    global::<UiScale>()
}

/// 当前缩放倍率（建树时无痕读取）
pub(crate) fn factor() -> f32 {
    signal().get_untracked().factor()
}

/// 施加新的缩放档位：更新全局信号并刷新组件库种子令牌
pub(crate) fn apply(scale: UiScale) {
    signal().set(scale);
    set_tokens(scaled_tokens(&crate::base_tokens(), scale));
}

/// 按缩放档位派生组件库令牌（100% 时原样返回基准令牌）
pub(crate) fn scaled_tokens(base: &Tokens, scale: UiScale) -> Tokens {
    if scale == UiScale::Scale100 {
        return base.clone();
    }
    let ratio = scale.factor();
    let mut updated = base.clone();
    for (name, fallback_value) in SCALED_LENGTH_TOKENS {
        let origin = base.number(name).unwrap_or(fallback_value);
        let scaled = if name.starts_with("text-") {
            (origin * ratio * 2.0).round() / 2.0
        } else {
            (origin * ratio).round()
        };
        updated.set_number(name, scaled);
    }
    updated
}

/// 布局长度按当前缩放换算并取整到整数点（100% 时原样返回，避免半像素发虚）
pub(crate) fn f(value: f32) -> f32 {
    let ratio = factor();
    if (ratio - 1.0).abs() < f32::EPSILON {
        value
    } else {
        (value * ratio).round()
    }
}

/// 字号按当前缩放换算（保留 0.5pt 精度，100% 时原样返回）
pub(crate) fn font(value: f32) -> f32 {
    let ratio = factor();
    if (ratio - 1.0).abs() < f32::EPSILON {
        value
    } else {
        (value * ratio * 2.0).round() / 2.0
    }
}

/// 长度换算成 `Points`
pub(crate) fn sp(value: f32) -> Points {
    px(f(value))
}

/// 字号换算成 `Points`
pub(crate) fn st(value: f32) -> Points {
    px(font(value))
}

/// 标题条高度：放大时跟着增高，且永不低于系统控制钮所需基准高度
pub(crate) fn title_bar_height() -> f32 {
    crate::TITLE_BAR_HEIGHT.max(f(crate::TITLE_BAR_HEIGHT))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 100% 原样返回；125% 时组件库种子令牌按比例放大
    #[test]
    fn scaled_tokens_preserve_100_and_scale_higher_tiers() {
        let base = crate::base_tokens();
        assert_eq!(scaled_tokens(&base, UiScale::Scale100), base);

        let large = scaled_tokens(&base, UiScale::Scale125);
        assert_eq!(large.number("control-height"), Some(40.0));
        assert_eq!(large.number("spacing"), Some(5.0));
        assert_eq!(large.number("text-control"), Some(17.5));
        assert_eq!(large.number("tabs-list-radius"), Some(10.0));
    }
}
