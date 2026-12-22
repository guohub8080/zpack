//! 共用小件：页面骨架（内容列 / 空态 hero）与反馈语汇（主按钮、取消钮、幽灵钮、引导钮、
//! 设置行）。交互铁律——凡可点必带悬停 + 按下反馈 + 手型——在这里一处落实，页面代码只管
//! 调用、不再内联三态。
//!
//! 按钮一律是组件库的 `button`（角色、键盘、禁用语义归它），zpack 的配色经主题令牌与
//! 三态覆盖落上去。组件库的根上只能挂 Tailwind 类与内联样式，尺寸走类——由这里的常量拼出来。

use std::path::PathBuf;

use nsh_core::element::View;
use nsh_core::prelude::*;
use nsh_longbridge::{ButtonVariant, IconName, ToastKind, button, toast};

use super::colors;
use super::icons::Art;
use super::scale::{self, sp, st};
use crate::background::spawn_detached;

/// 内容列的左右留白（页面内容与标题条共用）
pub(crate) const CONTENT_PAD_X: f32 = 28.0;

/// 内容列顶部与底部的呼吸
const CONTENT_PAD_TOP: f32 = 10.0;
const CONTENT_PAD_BOTTOM: f32 = 16.0;

/// 内容列的最大行宽
const CONTENT_MAX_WIDTH: f32 = 640.0;

/// 主行动行：钮高、圆角、左右内边距、上距、钮间距（压缩台定案的节奏，全页面统一）
pub(crate) const CTA_HEIGHT: f32 = 44.0;
const CTA_RADIUS: f32 = 8.0;
const CTA_PADDING_X: f32 = 16.0;
const CTA_ROW_MARGIN: f32 = 24.0;
const CTA_ROW_GAP: f32 = 10.0;

/// 空态 hero：标题字号、副标与标题之间、按钮行上距、底部多留的一口气
const HERO_TITLE_SIZE: f32 = 26.0;
const HERO_SUBTITLE_GAP: f32 = 10.0;
const HERO_ACTION_MARGIN: f32 = 28.0;
const HERO_BOTTOM_PADDING: f32 = 56.0;

/// 引导行：上内边距、下内边距、句钮之间、引导句收缩的下限
const LEAD_ROW_PADDING_TOP: f32 = 14.0;
const LEAD_ROW_PADDING_BOTTOM: f32 = 4.0;
const LEAD_ROW_GAP: f32 = 8.0;
const LEAD_SENTENCE_MIN_WIDTH: f32 = 120.0;

/// 「浏览选择…」小钮：高、左右内边距、圆角
const BROWSE_HEIGHT: f32 = 24.0;
const BROWSE_PADDING_X: f32 = 10.0;
const BROWSE_RADIUS: f32 = 7.0;

/// 行内幽灵钮（取消 / 显示 / 清掉已结束）：高、左右内边距、圆角
const GHOST_HEIGHT: f32 = 22.0;
const GHOST_PADDING_X: f32 = 8.0;
const GHOST_RADIUS: f32 = 6.0;

/// 复制钮：高、左右内边距、圆角
const COPY_HEIGHT: f32 = 26.0;
const COPY_PADDING_X: f32 = 10.0;
const COPY_RADIUS: f32 = 6.0;

/// 设置行：行内边距、列间距、标签列宽与两行文字之间
const SETTING_PAD_Y: f32 = 8.0;
const SETTING_GAP: f32 = 12.0;
const SETTING_LABEL_WIDTH: f32 = 84.0;
const SETTING_LABEL_GAP: f32 = 2.0;

/// 清单行 / 文件字段里体积标签的字号：次要信息，比正文小一号
pub(crate) const SIZE_LABEL_SIZE: f32 = 12.0;

/// 正文与控件文字的字号
pub(crate) const BODY_SIZE: f32 = 13.0;

/// 卡片的圆角
const CARD_RADIUS: f32 = 10.0;

/// 描边类控件「按下」时的底色：悬停底向正文色调这么多
const PRESSED_SHADE: f32 = 0.08;

/// 开源仓库地址（设置页链接；显示文字去掉协议头）
pub(crate) const REPO_URL: &str = "https://github.com/guohub8080/zpack";

/// 描边类控件按下时的底色：比悬停底色再深一档（悬停底向正文色调 8%，深浅色都成立）。
pub(crate) fn pressed_shade() -> AdaptiveColor {
    let hover = colors::surface_hover();
    let text = colors::text();
    AdaptiveColor::new(
        hover.light.mix(text.light, PRESSED_SHADE),
        hover.dark.mix(text.dark, PRESSED_SHADE),
    )
}

/// 给组件库的根挂尺寸类：高、圆角、左右内边距（按当前界面缩放换算），后面再跟几个类
fn sized(height: f32, radius: f32, padding_x: f32, classes: &str) -> SharedString {
    let height = scale::f(height);
    let radius = scale::f(radius);
    let padding_x = scale::f(padding_x);
    format!("h-[{height:.0}px] rounded-[{radius:.0}px] px-[{padding_x:.0}px] {classes}").into()
}

/// 页面的内容列：左对齐、统一留白、行宽封顶，页面内容把它撑满。外面由 [`scroll_page`] 包一层
/// 滚动。这里不能给子项左对齐（`items_start`）——那样子项只占内容的宽，整页会被最窄的那一行
/// 挤瘦；空态页不走这一列
pub(crate) fn page_column() -> View {
    view()
        .w_full()
        .max_w(sp(CONTENT_MAX_WIDTH))
        .pt(sp(CONTENT_PAD_TOP))
        .px(sp(CONTENT_PAD_X))
        .pb(sp(CONTENT_PAD_BOTTOM))
}

/// 可滚动的页面：内容列垫在滚动区里。空态页不走这里——垂直居中要没有滚动容器承载
pub(crate) fn scroll_page(content: impl IntoElement) -> impl IntoElement {
    scroll()
        .flex_1()
        .min_h(px(0.0))
        .child(page_column().child(content))
}

/// 空态邀请块：标题 + 副文案 +（可选）动作按钮，垂直居中且底部多留一口气
/// （光学重心略高于几何中心是大标题版式的惯例）
pub(crate) fn hero(
    title: &'static str,
    subtitle: &'static str,
    action: Option<AnyElement>,
) -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .justify_center()
        .items_start()
        .px(sp(CONTENT_PAD_X))
        .pb(sp(HERO_BOTTOM_PADDING))
        .child(
            text(title)
                .text_size(st(HERO_TITLE_SIZE))
                .font_weight(FontWeight::BOLD),
        )
        .child(
            text(subtitle)
                .text_size(st(BODY_SIZE))
                .text_color(colors::text_muted())
                .mt(sp(HERO_SUBTITLE_GAP)),
        )
        .child(action.map(|action| {
            view()
                .mt(sp(HERO_ACTION_MARGIN))
                .child(action)
                .into_element()
        }))
}

/// 引导行：状态句 +「浏览选择…」钮。放不下才换行——句子先收缩折行，窄到连下限都放不下
/// 按钮才换行（刻录页先例，用户选定）
pub(crate) fn lead_row(
    sentence: impl Fn() -> String + 'static,
    action: impl IntoElement,
) -> impl IntoElement {
    lead_row_with(sentence, action, None)
}

/// 引导行：状态句 +「浏览选择…」钮 +（可选）钉在行尾的另一个钮（如「清空」）。
/// 放不下才换行——句子先收缩折行，窄到连下限都放不下按钮才换行
pub(crate) fn lead_row_with(
    sentence: impl Fn() -> String + 'static,
    action: impl IntoElement,
    trailing: Option<AnyElement>,
) -> impl IntoElement {
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(sp(LEAD_ROW_GAP))
        .pt(sp(LEAD_ROW_PADDING_TOP))
        .pb(sp(LEAD_ROW_PADDING_BOTTOM))
        .child(
            text(sentence)
                .text_size(st(BODY_SIZE))
                .text_color(colors::text_muted())
                .flex_1()
                .basis(sp(LEAD_SENTENCE_MIN_WIDTH)),
        )
        .child(action)
        .children(trailing)
}

/// 「浏览选择…」描边小钮（空态 hero 与引导行共用）：品牌蓝字，悬停浅底 + 蓝描边，
/// 按下底色加深
pub(crate) fn browse_button(
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .variant(ButtonVariant::Outline)
        .on_press(move |_: &_| on_press())
        .app_class(Some(sized(
            BROWSE_HEIGHT,
            BROWSE_RADIUS,
            BROWSE_PADDING_X,
            "shrink-0 cursor-pointer",
        )))
        .hover(|s| s.bg(colors::surface_hover()).border_color(colors::accent()))
        .active(|s| s.bg(pressed_shade()).border_color(colors::accent()))
        .child(
            text(label)
                .text_size(st(BODY_SIZE))
                .text_color(colors::accent()),
        )
}

/// 「选择文件夹…」钮（刻录页引导行）：文件夹图标 + 灰字、无底，悬停浅底、按下加深。
/// 与「浏览选择…」同高，两个并排齐眉
pub(crate) fn folder_button(
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .variant(ButtonVariant::Ghost)
        .icon(IconName::Folder)
        .accessibility_label(label)
        .on_press(move |_: &_| on_press())
        .app_class(Some(sized(
            BROWSE_HEIGHT,
            BROWSE_RADIUS,
            BROWSE_PADDING_X,
            "shrink-0 cursor-pointer",
        )))
        .hover(|s| s.bg(colors::surface_hover()))
        .active(|s| s.bg(pressed_shade()))
        .child(
            text(label)
                .text_size(st(BODY_SIZE))
                .font_weight(FontWeight::NORMAL)
                .text_color(colors::text_muted()),
        )
}

/// 行内幽灵钮（取消 / 显示 / 清掉已结束）：灰字无底，悬停浅底、按下加深
pub(crate) fn ghost_button(
    label: impl Fn() -> String + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .variant(ButtonVariant::Ghost)
        .on_press(move |_: &_| on_press())
        .app_class(Some(sized(
            GHOST_HEIGHT,
            GHOST_RADIUS,
            GHOST_PADDING_X,
            "shrink-0 cursor-pointer",
        )))
        .hover(|s| s.bg(colors::surface_hover()))
        .active(|s| s.bg(pressed_shade()))
        .child(
            text(label)
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
}

/// 复制钮：描边品牌蓝字，悬停浅底 + 蓝描边、按下底色加深。点后写系统剪贴板并提示一声
pub(crate) fn copy_button(content: impl Fn() -> String + 'static) -> impl IntoElement {
    button()
        .variant(ButtonVariant::Outline)
        .on_press(move |_: &_| copy(content()))
        .app_class(Some(sized(
            COPY_HEIGHT,
            COPY_RADIUS,
            COPY_PADDING_X,
            "shrink-0 cursor-pointer",
        )))
        .hover(|s| s.bg(colors::surface_hover()).border_color(colors::accent()))
        .active(|s| s.bg(pressed_shade()).border_color(colors::accent()))
        .child(
            text("复制")
                .text_size(st(BODY_SIZE))
                .text_color(colors::accent()),
        )
}

/// 主按钮：品牌蓝底，悬停加深、按下更深；不可用时浅灰底灰字、不接指针
pub(crate) fn primary_cta(
    label: &'static str,
    enabled: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    primary_cta_named(None, label, enabled, on_press)
}

/// 同 [`primary_cta`]，另给一个无障碍名——钮上的字与侧栏的页名同名时（「加密」「生成密钥」），
/// 屏幕阅读器与测试靠它区分
pub(crate) fn primary_cta_named(
    name: Option<&'static str>,
    label: &'static str,
    enabled: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    primary_cta_showing(name, move || label.to_owned(), enabled, on_press)
}

/// 主按钮，钮上的字跟着状态走：刻录页点得动是「刻录」，点不动直接写被什么挡住
/// （缺内容还是缺刻录机）。不给无障碍名时，读屏听到的是钮上此刻的字
pub(crate) fn primary_cta_showing(
    name: Option<&'static str>,
    label: impl Fn() -> String + 'static,
    enabled: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .variant(ButtonVariant::Default)
        .accessibility_label(name.map(SharedString::from))
        .disabled(move || !enabled())
        .on_press(move |_: &_| on_press())
        .app_class(Some(sized(
            CTA_HEIGHT,
            CTA_RADIUS,
            CTA_PADDING_X,
            "flex-1 cursor-pointer",
        )))
        .active(|s| s.bg(colors::accent_pressed()))
        .disabled_style(|s| {
            s.opacity(1.0)
                .bg(colors::surface_hover())
                .text_color(colors::text_muted())
        })
        .child(
            text(label)
                .text_size(st(BODY_SIZE))
                .font_weight(FontWeight::NORMAL),
        )
}

/// 次一档的通栏钮（「解压这个归档」）：描边、正文字色，悬停浅底 + 蓝描边蓝字，按下加深。
/// 与主按钮同高同圆角——页面上没有品牌蓝的主按钮时，往前走的那一步是它
pub(crate) fn outline_cta(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    let hovered = signal(false);
    button()
        .variant(ButtonVariant::Outline)
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press(move |_: &_| on_press())
        .app_class(Some(sized(
            CTA_HEIGHT,
            CTA_RADIUS,
            CTA_PADDING_X,
            "flex-1 cursor-pointer",
        )))
        .hover(|s| s.bg(colors::surface_hover()).border_color(colors::accent()))
        .active(|s| s.bg(pressed_shade()).border_color(colors::accent()))
        .child(text(label).text_size(st(BODY_SIZE)).text_color(move || {
            if hovered.get() {
                colors::accent()
            } else {
                colors::text()
            }
        }))
}

/// 回退类动作钮（取消 / 清除）：描边灰字，悬停泛红、按下更红
pub(crate) fn cancel_button(
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let hovered = signal(false);
    button()
        .variant(ButtonVariant::Outline)
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press(move |_: &_| on_press())
        .app_class(Some(sized(
            CTA_HEIGHT,
            CTA_RADIUS,
            CTA_PADDING_X,
            "shrink-0 cursor-pointer",
        )))
        .hover(|s| s.bg(colors::danger_hover()).border_color(colors::danger()))
        .active(|s| {
            s.bg(colors::danger_pressed())
                .border_color(colors::danger())
        })
        .child(text(label).text_size(st(BODY_SIZE)).text_color(move || {
            if hovered.get() {
                colors::danger()
            } else {
                colors::text_muted()
            }
        }))
}

/// 主行动行（钮高 44、上距 24、钮间距 10）
pub(crate) fn cta_row() -> View {
    view()
        .flex_row()
        .items_center()
        .gap(sp(CTA_ROW_GAP))
        .mt(sp(CTA_ROW_MARGIN))
}

/// 设置行的两列：左标签列（名 + 一行提示）、右控件。行内垂直居中
pub(crate) fn setting_row(
    label: &'static str,
    hint: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    setting_row_with(label, move || hint.to_owned(), control)
}

/// 同 [`setting_row`]，提示语跟着状态变（如解压密码的「仅加密归档需要」/「归档已加密」）
pub(crate) fn setting_row_with(
    label: &'static str,
    hint: impl Fn() -> String + 'static,
    control: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(SETTING_GAP))
        .py(sp(SETTING_PAD_Y))
        .child(label_column(label, hint, 0.0))
        .child(control)
}

/// 同 [`setting_row`]，但标签与控件顶对齐——多行控件居中会把标签吊在半空。
/// 标签补一段与控件框上内边距同值的留白，两列的字带对齐
pub(crate) fn setting_row_top(
    label: &'static str,
    hint: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    setting_row_top_with(label, move || hint.to_owned(), control)
}

/// 同 [`setting_row_top`]，提示语跟着状态变（刻录机的「共 2 台」/「未检测到刻录机」）
pub(crate) fn setting_row_top_with(
    label: &'static str,
    hint: impl Fn() -> String + 'static,
    control: impl IntoElement,
) -> impl IntoElement {
    // 与多行控件框的上内边距同值（头渲实测定案，别凭感觉调）
    const CONTROL_TOP_PADDING: f32 = 5.0;
    view()
        .flex_row()
        .items_start()
        .gap(sp(SETTING_GAP))
        .py(sp(SETTING_PAD_Y))
        .child(label_column(label, hint, CONTROL_TOP_PADDING))
        .child(control)
}

/// 设置行左列：标签 + 提示（提示一律短文案，一行放得下）
fn label_column(
    label: &'static str,
    hint: impl Fn() -> String + 'static,
    top_padding: f32,
) -> impl IntoElement {
    view()
        .w(sp(SETTING_LABEL_WIDTH))
        .flex_none()
        .gap(sp(SETTING_LABEL_GAP))
        .pt(sp(top_padding))
        .child(text(label).text_size(st(BODY_SIZE)))
        .child(
            text(hint)
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
}

/// 设置行的控件列：控件 + 其下的行内校验红字（没有问题时不出）
pub(crate) fn setting_control(
    issue: Option<Memo<String>>,
    control: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .child(control)
        .children(issue.map(|issue| {
            when(
                move || !issue.with(|issue| issue.is_empty()),
                move || issue_row(issue),
            )
        }))
}

/// 校验红字前的红圆叉边长
const ISSUE_ART_SIZE: f32 = 13.0;

/// 校验红字：红圆叉 + 原因
fn issue_row(issue: Memo<String>) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(6.0))
        .pt(sp(4.0))
        .px(sp(2.0))
        .child(Art::Error.view(ISSUE_ART_SIZE))
        .child(
            text(move || issue.get())
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::danger())
                .flex_1()
                .min_w(px(0.0)),
        )
}

/// 卡片：白底描边圆角
pub(crate) fn card() -> View {
    view()
        .bg(colors::surface())
        .border_1()
        .border_color(colors::border())
        .rounded(sp(CARD_RADIUS))
}

/// 清单行 / 卡片里的路径文字：完整显示，放不下就换行——不截断、不分色
pub(crate) fn path_cell(path: String) -> impl IntoElement {
    text(path).text_size(st(BODY_SIZE)).flex_1().min_w(px(0.0))
}

/// 文件管理器里「显示」动作的文案，按平台
pub(crate) fn reveal_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "在资源管理器中显示"
    } else if cfg!(target_os = "linux") {
        "在文件管理器中显示"
    } else {
        "在 Finder 中显示"
    }
}

/// 在系统文件管理器里展示并尽量选中这个文件
pub(crate) fn reveal(path: String) {
    spawn_detached(async move {
        if let Err(error) = reveal_path(PathBuf::from(path)).await {
            log::warn!("在文件管理器中显示失败：{error}");
        }
    });
}

/// 写进系统剪贴板并提示「已复制」。交给了系统但系统不回话的（Linux 等）按成功算——
/// 回读剪贴板核对反而会卡住
pub(crate) fn copy(text: String) {
    copy_showing(text, "已复制");
}

/// 同 [`copy`]，提示语由调用方给（「已复制哈希值」「已复制原文」…）
pub(crate) fn copy_showing(text: String, said: &'static str) {
    spawn_detached(async move {
        if set_clipboard_text(text).await == ClipboardWrite::Failed {
            toast("复制失败：系统剪贴板正被别的应用占着")
                .kind(ToastKind::Error)
                .show();
        } else {
            toast(said).show();
        }
    });
}
