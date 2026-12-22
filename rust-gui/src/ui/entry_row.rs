//! 清单里的一行：类型图钉 + 完整路径 + 行尾的尺寸槽。鼠标悬在行上时尺寸淡出、移出徽章滑入
//! （徽章叠在槽上，静默时行右侧不留空档）。压缩台的输入清单与解压台的归档共用。
//!
//! 悬停由外面交给它：可拖拽清单里的行由清单盯着（它自己就是手势把手），单独的一行由
//! [`standalone_row`] 盯，不排序的清单由 [`plain_list`] 盯。

use nsh_core::prelude::*;
use nsh_longbridge::{ButtonVariant, button};

use super::colors;
use super::icons::Art;
use super::parts::{self, SIZE_LABEL_SIZE};
use super::reorder_list::RowHover;
use super::scale::{self, sp, st};
use crate::sizing::Sizer;

/// 行的上下、左右内边距，图钉与文字之间
const ROW_PAD_Y: f32 = 9.0;
const ROW_PAD_X: f32 = 12.0;
const ROW_GAP: f32 = 10.0;

/// 类型图钉的边长
const ROW_ART_SIZE: f32 = 14.0;

/// 行尾尺寸槽：高与最窄宽度（徽章的落点）
const SLOT_SIDE: f32 = 24.0;

/// 移出徽章：边长、悬停放大到、滑入的起点、淡入淡出的时长
const BADGE_SIZE: f32 = 14.0;
const BADGE_HOVER_SCALE: f32 = 1.3;
const BADGE_SLIDE_FROM: f32 = 5.0;

/// 尺寸与徽章交叉淡换的时长（毫秒）
const REVEAL_MS: f32 = 110.0;

/// 一行的内容。`hovered` 是这一行此刻的悬停态；`last` 为真时行底不画分隔线（清单增减后
/// 末行会换人，所以读了就跟着变）。`size_label` 是行尾槽里的字
pub(crate) fn entry_row(
    hovered: Signal<bool>,
    path: String,
    art: Art,
    size_label: impl Fn() -> String + 'static,
    on_remove: impl Fn() + 'static,
    last: Memo<bool>,
) -> AnyElement {
    let reveal = animated_value(0.0);
    let badge_scale = animated_value(1.0);
    effect(move || {
        reveal.timing(f32::from(hovered.get()), REVEAL_MS, Easing::EaseOut);
    });
    let slot_side = scale::f(SLOT_SIDE);
    view()
        .flex_row()
        .items_center()
        .gap(sp(ROW_GAP))
        .py(sp(ROW_PAD_Y))
        .px(sp(ROW_PAD_X))
        // 行间 1px 分隔线（末行不加）
        .style_when(
            move || !last.get(),
            |style| style.border_b_1().border_color(colors::border()),
        )
        .child(art.view(ROW_ART_SIZE))
        .child(parts::path_cell(path.clone()))
        .child(
            view()
                .flex_none()
                .relative()
                .h(px(slot_side))
                .min_w(px(slot_side))
                .items_center()
                .justify_end()
                .child(
                    text(size_label)
                        .font_family(crate::assets::MONO)
                        .text_size(st(SIZE_LABEL_SIZE))
                        .text_color(colors::text_muted())
                        .bind_opacity(&reveal.interpolate(&[0.0, 1.0], &[1.0, 0.0])),
                )
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .icon_only(true)
                        .accessibility_label("移出清单")
                        .on_press(move |_: &_| on_remove())
                        .on_mouse_enter(move |_: &MouseEvent| {
                            badge_scale.timing(BADGE_HOVER_SCALE, REVEAL_MS, Easing::EaseOut);
                        })
                        .on_mouse_leave(move |_: &MouseEvent| {
                            badge_scale.timing(1.0, REVEAL_MS, Easing::EaseOut);
                        })
                        .active(|style| style.translate_y(px(1.0)))
                        .app_class(Some(
                            format!(
                                "absolute right-0 top-0 h-[{slot_side:.0}px] w-[{slot_side:.0}px] cursor-pointer rounded-md"
                            )
                            .into(),
                        ))
                        .bind_opacity(&reveal)
                        .bind_translate_x(
                            &reveal.interpolate(&[0.0, 1.0], &[BADGE_SLIDE_FROM, 0.0]),
                        )
                        .bind_scale(&badge_scale)
                        .child(Art::RemoveBadge.view(BADGE_SIZE)),
                ),
        )
        .into_element()
}

/// 不在可拖拽清单里的单独一行（解压台的归档）：自己盯悬停——悬停时行底泛灰，行尾的浮现钮靠它
pub(crate) fn standalone_row(
    path: String,
    art: Art,
    size_label: impl Fn() -> String + 'static,
    on_remove: impl Fn() + 'static,
) -> AnyElement {
    let hovered = signal(false);
    view()
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .hover(|style| style.bg(colors::surface_hover()))
        .child(entry_row(
            hovered,
            path,
            art,
            size_label,
            on_remove,
            computed(|| true),
        ))
        .into_element()
}

/// 输入清单（压缩台、刻录页）里的一行，放在可拖拽排序的清单里：类型图钉按是不是文件夹挑，
/// 行尾是体积槽（文件夹先「计算中」，量完自己刷新）。`inputs` 是整张清单——末行不画分隔线，
/// 清单增减后末行会换人，分隔线跟着现在的位置走
pub(crate) fn input_row(
    sizes: Sizer,
    inputs: Signal<Vec<String>>,
    path: ReadSignal<String>,
    index: ReadSignal<usize>,
    on_remove: impl Fn(&str) + 'static,
) -> AnyElement {
    let shown_path = path.with_untracked(String::clone);
    let is_dir = std::path::Path::new(&shown_path).is_dir();
    let art = if is_dir { Art::Folder } else { Art::File };
    let hovered = use_context::<RowHover>()
        .map(|RowHover(hovered)| hovered)
        .unwrap_or_else(|| signal(false));
    let last = computed(move || index.get() + 1 == inputs.with(Vec::len));
    entry_row(
        hovered,
        shown_path.clone(),
        art,
        sizes.label(shown_path.clone(), is_dir),
        move || on_remove(&shown_path),
        last,
    )
}

/// 不排序的清单（文件哈希、PDF 合并这些）：逐行 [`entry_row`]，行间有分隔线，每一行自己盯悬停。
/// `on_remove` 点名要移出的路径
pub(crate) fn plain_list(
    inputs: Signal<Vec<String>>,
    sizes: Sizer,
    on_remove: impl Fn(&str) + Clone + 'static,
) -> AnyElement {
    each(
        inputs,
        |path: &String| path.clone(),
        move |path: ReadSignal<String>, index: ReadSignal<usize>| {
            let shown = path.with_untracked(String::clone);
            let hovered = signal(false);
            // 清单增减后末行会换人：分隔线跟着现在的位置走
            let last = computed(move || index.get() + 1 == inputs.with(Vec::len));
            let remove = on_remove.clone();
            view()
                .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                .hover(|style| style.bg(colors::surface_hover()))
                .child(entry_row(
                    hovered,
                    shown.clone(),
                    Art::File,
                    sizes.label(shown.clone(), false),
                    move || remove(&shown),
                    last,
                ))
                .into_element()
        },
    )
}
