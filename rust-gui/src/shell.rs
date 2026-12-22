//! 壳：左边一条侧栏（分组导航 + 钉在底角的处理台），右边是当前页——标题条、内容、水印、
//! 拖入反馈。量取自 rust-gui/DESIGN.md。

use nsh_core::prelude::*;

use crate::nav::{self, Page, Route};
use crate::tasks;
use crate::ui::colors;
use crate::ui::icons;
use crate::ui::parts::CONTENT_PAD_X;
use crate::ui::scale::{self, sp, st};

/// 侧栏宽
const SIDEBAR_WIDTH: f32 = 176.0;

/// macOS 的红绿灯在左上角：侧栏顶部要让到它们下缘
const TRAFFIC_LIGHTS_CLEARANCE: f32 = 42.0;

/// 控制钮不在左边时（Windows / Linux）顶上只留一口气
const TOP_BREATH: f32 = 10.0;

/// 品牌行：行高、Z 的边长、左缩进（与导航图标列对齐）
const BRAND_ROW_HEIGHT: f32 = 28.0;
const BRAND_Z_SIZE: f32 = 19.0;
const BRAND_INSET: f32 = 20.0;

/// 品牌行到首个分组之间
const AFTER_BRAND: f32 = 4.0;

/// 导航项：行内边距、圆角、图标与文字之间
const NAV_PAD_Y: f32 = 7.0;
const NAV_PAD_X: f32 = 10.0;
const NAV_RADIUS: f32 = 8.0;
const NAV_GAP: f32 = 10.0;

/// 导航列的左右外边距、行间
const NAV_COLUMN_INSET: f32 = 10.0;
const NAV_ROW_GAP: f32 = 2.0;

/// 设置项上方留出分组级的间距：不让它看着像「加密与编码」的最后一项
const BEFORE_SETTINGS: f32 = 6.0;

/// 钉底的处理台上方必须留的间隙：滚动区下沿会把一行切成半截，不留间隙时这半截行
/// （悬停 / 选中高亮时尤其明显）会紧贴到固定按钮顶上
const PINNED_GAP: f32 = 6.0;
const PINNED_BOTTOM: f32 = 10.0;

/// 品牌水印：边长、不透明度、贴角溢出
const WATERMARK_SIZE: f32 = 230.0;
const WATERMARK_OPACITY: f32 = 0.06;
const WATERMARK_OVERFLOW: f32 = 36.0;

/// 拖入反馈：内嵌圆角环的内缩与圆角
const DROP_RING_INSET: f32 = 8.0;
const DROP_RING_RADIUS: f32 = 14.0;

/// 整个壳：侧栏 + 内容区
pub(crate) fn shell() -> impl IntoElement {
    view()
        .flex_1()
        .flex_row()
        .bg(colors::background())
        .text_color(colors::text())
        .text_size(st(13.0))
        .child(sidebar())
        .child(pane())
}

/// 侧栏：让位区 + 品牌行 + 导航（末项设置）+ 钉底的处理台
fn sidebar() -> impl IntoElement {
    let route = nav::route();
    view()
        .w(sp(SIDEBAR_WIDTH))
        .flex_none()
        .bg(colors::rail())
        .child(view().h(px(top_clearance())).flex_none().window_drag(true))
        .child(brand_row())
        .child(view().h(sp(AFTER_BRAND)).flex_none())
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view()
                        .flex_none()
                        .mx(sp(NAV_COLUMN_INSET))
                        .pb(sp(8.0))
                        .children(
                            nav::groups()
                                .iter()
                                .map(|group| group_column(route, group.title, group.pages)),
                        )
                        .child(view().h(sp(BEFORE_SETTINGS)).flex_none())
                        .child(nav_item(route, Page::Settings, None)),
                ),
        )
        .child(
            view()
                .flex_none()
                .mt(sp(PINNED_GAP))
                .mx(sp(NAV_COLUMN_INSET))
                .mb(sp(PINNED_BOTTOM))
                .child(nav_item(route, Page::Tasks, Some(tasks::running_count()))),
        )
}

/// 侧栏顶部让多高：红绿灯在左上（macOS）就让到它们下缘，否则只留一口气
fn top_clearance() -> f32 {
    if cfg!(target_os = "macos") {
        TRAFFIC_LIGHTS_CLEARANCE
    } else {
        scale::f(TOP_BREATH)
    }
}

/// 品牌行：双色 Z + 字标（整行可拖窗口）
fn brand_row() -> impl IntoElement {
    view()
        .h(sp(BRAND_ROW_HEIGHT))
        .flex_none()
        .flex_row()
        .items_center()
        .pl(sp(BRAND_INSET))
        .gap(sp(8.0))
        .window_drag(true)
        .child(icons::brand_z(BRAND_Z_SIZE))
        .child(
            text("zpack")
                .text_size(st(14.0))
                .font_weight(FontWeight::BOLD)
                .text_color(colors::text()),
        )
}

/// 一个分组：小标 + 它下面的页
fn group_column(route: Signal<Route>, title: &'static str, pages: &[Page]) -> impl IntoElement {
    view()
        .flex_none()
        .gap(sp(NAV_ROW_GAP))
        .child(section_header(title))
        .children(pages.iter().map(|page| nav_item(route, *page, None)))
}

/// 侧栏分区小标：小号弱化文字，与导航项左对齐
fn section_header(title: &'static str) -> impl IntoElement {
    text(title)
        .text_size(st(12.0))
        .text_color(colors::text_muted())
        .mt(sp(8.0))
        .mb(sp(2.0))
        .ml(sp(NAV_PAD_X))
}

/// 侧栏导航项：选中 = 深蓝胶囊 + 白字白图标。悬停与按下各有反馈（未选中按下比悬停再深一档，
/// 选中按下用更深的蓝）。`badge` 大于 0 时在行尾出一枚角标
fn nav_item(route: Signal<Route>, page: Page, badge: Option<Memo<usize>>) -> impl IntoElement {
    let chosen = computed(move || route.get().0 == page);
    view()
        .flex_row()
        .items_center()
        .gap(sp(NAV_GAP))
        .py(sp(NAV_PAD_Y))
        .px(sp(NAV_PAD_X))
        .rounded(sp(NAV_RADIUS))
        .cursor_pointer()
        .role(AccessibilityRole::Button)
        .label(page.label())
        .accessibility_state(move || AccessibilityState {
            selected: chosen.get(),
            ..AccessibilityState::default()
        })
        .style_when(chosen, |s| s.bg(colors::pill()))
        .hover(|s| {
            s.bg(move || {
                if chosen.get() {
                    colors::pill_hover()
                } else {
                    colors::rail_hover()
                }
            })
        })
        .active(|s| {
            s.bg(move || {
                if chosen.get() {
                    colors::pill_pressed()
                } else {
                    colors::rail_pressed()
                }
            })
        })
        .child(page.icon().view().size(sp(16.0)).text_color(move || {
            if chosen.get() {
                colors::on_accent()
            } else {
                colors::text_muted()
            }
        }))
        .child(
            text(page.label())
                .text_size(st(13.0))
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(move || {
                    if chosen.get() {
                        colors::on_accent()
                    } else {
                        colors::text()
                    }
                }),
        )
        .child(badge.map(|count| {
            when(
                move || count.get() > 0,
                move || running_badge(chosen, count),
            )
        }))
        .on_press(move || route.set(Route(page)))
}

/// 处理台行尾的运行中角标
fn running_badge(chosen: Memo<bool>, count: Memo<usize>) -> impl IntoElement {
    view()
        .flex_none()
        .px(sp(6.0))
        .py(sp(1.0))
        .rounded_full()
        .bg(move || {
            if chosen.get() {
                colors::on_accent().opacity(0.25)
            } else {
                colors::text().opacity(0.10)
            }
        })
        .child(
            text(move || count.get().to_string())
                .text_size(st(11.0))
                .text_color(move || {
                    if chosen.get() {
                        colors::on_accent()
                    } else {
                        colors::text()
                    }
                }),
        )
}

/// 内容区：水印垫底，标题条 + 分隔线 + 当前页；拖入文件时盖一圈反馈（只在这一页接文件时）
fn pane() -> impl IntoElement {
    let drag_over = nav::drag_over();
    let route = nav::route();
    view()
        .flex_1()
        .min_w(px(0.0))
        .bg(colors::background())
        .overflow_hidden()
        .on_file_drag_enter(move |_: &FileDragEvent| drag_over.set(nav::DragOver(true)))
        .on_file_drag_leave(move || drag_over.set(nav::DragOver(false)))
        .on_file_drop(move |event: &FileDropEvent| {
            drag_over.set(nav::DragOver(false));
            nav::dropped(nav::paths_from_uris(&event.uris));
        })
        .child(watermark())
        .child(title_bar())
        .child(view().h(px(1.0)).flex_none().bg(colors::border()))
        .child(view().flex_1().min_h(px(0.0)).child(current_page()))
        .child(when(
            move || drag_over.get().0 && crate::pages::takes_drop(route.get().0),
            drop_ring,
        ))
}

/// 品牌时刻：右下角的 Z 水印，垫在内容层下（低透明度不扰阅读）。不接指针——它参与命中
/// 会挡住重叠处的可点控件
fn watermark() -> impl IntoElement {
    icons::brand_z(WATERMARK_SIZE)
        .absolute()
        .right(sp(-WATERMARK_OVERFLOW))
        .bottom(sp(-WATERMARK_OVERFLOW))
        .opacity(WATERMARK_OPACITY)
}

/// 页面标题条：与侧栏导航同名，整条可拖窗口；右边给系统的窗口控制钮让位
fn title_bar() -> impl IntoElement {
    view()
        .h(px(scale::title_bar_height()))
        .flex_none()
        .flex_row()
        .items_center()
        .pl(sp(CONTENT_PAD_X))
        .pr(move || title_bar_inset().right + sp(CONTENT_PAD_X))
        .window_drag(true)
        .child(
            text(move || nav::route().get().0.label())
                .text_size(st(15.0))
                .font_weight(FontWeight::BOLD),
        )
}

/// 系统的窗口控制钮占了标题条多宽（没有自绘标题栏的平台、全屏时都是零）
fn title_bar_inset() -> Edges<Points> {
    nsh_core::element::desktop::title_bar()
}

/// 当前页。只认当前在哪一页：页面自己读的东西变了不重做整页
fn current_page() -> impl IntoElement {
    let route = nav::route();
    dynamic(move || {
        let page = route.get().0;
        untracked(|| crate::pages::page(page))
    })
}

/// 拖入反馈：内嵌圆角环 + 品牌蓝薄雾。不接指针
fn drop_ring() -> impl IntoElement {
    view()
        .absolute()
        .inset(sp(DROP_RING_INSET))
        .rounded(sp(DROP_RING_RADIUS))
        .border_1()
        .border_color(colors::accent())
        .bg(colors::drop_haze())
        .pointer_events(PointerEvents::None)
}
