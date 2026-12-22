//! 工具页的小件：引导句、段选、只读字段（文件 / 文件夹，字段级拖放目标）、结果行、错误行、
//! 主行动行、胶囊。加密与编码家族与后面的转换页共用——观感与反馈在这里一处落实，页面代码
//! 只管调用。
//!
//! 段选是组件库的 `tabs`（分段形态）配 zpack 的令牌：浅灰轨道、选中的品牌蓝胶囊、未选灰字。
//! 只读字段自己画框——它是拖放目标，拖着进来的高亮要改的就是这个框。

use std::path::{Path, PathBuf};

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::{
    ButtonVariant, IconName, SelectItem, Size, TabsVariant, ToastKind, button, select, switch,
    tabs, tabs_list, tabs_trigger, toast,
};

use super::colors;
use super::icons::{Art, Icon};
use super::parts::{self, BODY_SIZE, SIZE_LABEL_SIZE};
use super::scale::{self, sp, st};
use crate::background::spawn_detached;
use crate::paths::file_name;
use crate::sizing::Sizer;
use crate::toolbox::ToolResult;

/// 工具页引导句的上下内边距
const LEAD_PAD_TOP: f32 = 14.0;
const LEAD_PAD_BOTTOM: f32 = 4.0;

/// 参数区：引导句之下的上距、行与行之间
pub(crate) const PARAMS_TOP: f32 = 12.0;
pub(crate) const PARAM_ROW_GAP: f32 = 4.0;

/// 结果行 / 错误行与上面的控件之间、行内图标与文字之间
pub(crate) const FEEDBACK_TOP: f32 = 12.0;
const FEEDBACK_GAP: f32 = 8.0;

/// 结果行 / 错误行里对钩、红叉的边长
const FEEDBACK_ART_SIZE: f32 = 14.0;

/// 只读字段：最窄、最矮、圆角、左内边距、内容之间、类型图钉的边长
const FIELD_MIN_WIDTH: f32 = 240.0;
const FIELD_MIN_HEIGHT: f32 = 32.0;
const FIELD_RADIUS: f32 = 8.0;
const FIELD_PAD_LEFT: f32 = 10.0;
const FIELD_GAP: f32 = 8.0;
const FIELD_ART_SIZE: f32 = 14.0;

/// 字段里拖着文件时的底色（品牌蓝 6%）
const FIELD_DRAG_TINT: f32 = 0.06;

/// 字段尾部的「选择」钮：高、左右内边距、圆角、距字段右缘的内缩（与钮在字段里的上下留白同值——
/// 悬停色块四边离字段描边一样远）
const PICK_HEIGHT: f32 = 24.0;
const PICK_PADDING_X: f32 = 8.0;
const PICK_RADIUS: f32 = 6.0;
const PICK_INSET: f32 = 4.0;
const PICK_LABEL: &str = "选择";

/// 「在 Finder 中显示」钮：高、左右内边距、圆角
const REVEAL_HEIGHT: f32 = 24.0;
const REVEAL_PADDING_X: f32 = 8.0;
const REVEAL_RADIUS: f32 = 6.0;

/// 描边小钮（清除 / 复制）：高、左右内边距、圆角
const SMALL_HEIGHT: f32 = 22.0;
const SMALL_PADDING_X: f32 = 8.0;
const SMALL_RADIUS: f32 = 6.0;

/// 胶囊：字号、上下与左右内边距
const PILL_FONT_SIZE: f32 = 11.0;
const PILL_PAD_Y: f32 = 3.0;
const PILL_PAD_X: f32 = 8.0;
const PILL_RADIUS: f32 = 9.0;

/// 提醒条：上下与左右内边距、圆角、图钉边长、底色的浓度
const WARNING_PAD_Y: f32 = 8.0;
const WARNING_PAD_X: f32 = 10.0;
const WARNING_RADIUS: f32 = 8.0;
const WARNING_ART_SIZE: f32 = 14.0;
const WARNING_TINT: f32 = 0.14;

/// 算法徽标：上下与左右内边距、圆角
const BADGE_PAD_Y: f32 = 2.0;
const BADGE_PAD_X: f32 = 5.0;
const BADGE_RADIUS: f32 = 4.0;

/// 主按钮旁边「处理中…」
const RUNNING_LABEL: &str = "处理中…";

/// 工具页的引导句：标题条之下、参数区之上的一行灰字
pub(crate) fn lead_text(sentence: &'static str) -> impl IntoElement {
    text(sentence)
        .text_size(st(BODY_SIZE))
        .text_color(colors::text_muted())
        .pt(sp(LEAD_PAD_TOP))
        .pb(sp(LEAD_PAD_BOTTOM))
}

/// 参数区的容器：引导句之下的两列设置行
pub(crate) fn params() -> View {
    view().mt(sp(PARAMS_TOP)).gap(sp(PARAM_ROW_GAP))
}

/// 段选：一项常选中。`selected` 报此刻选的是 `names` 里的第几项；选了别的就调 `choose`
pub(crate) fn segmented(
    label: &'static str,
    names: &'static [&'static str],
    selected: impl Fn() -> usize + Clone + 'static,
    choose: impl Fn(usize) + 'static,
) -> impl IntoElement {
    let count = names.len();
    tabs()
        .value(move || Some(SharedString::from(selected().to_string())))
        .on_change(move |chosen: &SharedString| {
            if let Ok(index) = chosen.parse::<usize>()
                && index < count
            {
                choose(index);
            }
        })
        .child(
            tabs_list()
                .variant(TabsVariant::Default)
                .size(Size::Sm)
                .accessibility_label(label)
                .children(names.iter().enumerate().map(|(index, name)| {
                    // 可点的东西手型（组件库缺省是箭头）
                    tabs_trigger()
                        .value(index.to_string())
                        .cursor(Cursor::Pointer)
                        .child(*name)
                })),
        )
}

/// 只读字段装的是什么
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    /// 一个文件：带类型图钉与体积，拖进来取头一个文件
    File,
    /// 一个文件夹：只有路径，拖进来取头一个文件夹
    Folder,
}

/// 只读字段：完整路径（空着是灰色的占位话）+ 尾部「选择」钮；文件字段另带类型图钉与体积。
/// 字段本身就是拖放目标——拖到哪个字段就填哪个；拖着进来时描边亮品牌蓝、底色泛一层蓝。
/// 拖进来的不对路（文件字段全是文件夹、文件夹字段全是文件）就说一声，不填。
/// `pick_title` 是「选择」钮的无障碍名，也是它弹出的选择框的标题
pub(crate) fn file_field(
    path: Signal<String>,
    placeholder: &'static str,
    pick_title: &'static str,
    kind: FieldKind,
    sizes: Sizer,
    on_pick: impl Fn() + 'static,
    on_drop: impl Fn(String) + 'static,
) -> impl IntoElement {
    let drag_over = signal(false);
    let wants_folder = kind == FieldKind::Folder;
    view()
        .flex_1()
        .min_w(sp(FIELD_MIN_WIDTH))
        .min_h(sp(FIELD_MIN_HEIGHT))
        .flex_row()
        .items_center()
        .gap(sp(FIELD_GAP))
        .pl(sp(FIELD_PAD_LEFT))
        .rounded(sp(FIELD_RADIUS))
        .border_1()
        .border_color(move || {
            if drag_over.get() {
                colors::accent()
            } else {
                colors::border()
            }
        })
        .bg(move || {
            if drag_over.get() {
                colors::accent().opacity(FIELD_DRAG_TINT)
            } else {
                colors::surface()
            }
        })
        .on_file_drag_enter(move |_: &FileDragEvent| drag_over.set(true))
        .on_file_drag_leave(move || drag_over.set(false))
        .on_file_drop(move |event: &FileDropEvent| {
            drag_over.set(false);
            let dropped = crate::nav::paths_from_uris(&event.uris);
            let (wanted, wrong): (Vec<_>, Vec<_>) = dropped
                .into_iter()
                .partition(|path| path.is_dir() == wants_folder);
            let wrong_name = wrong
                .first()
                .map(|path| file_name(&path.to_string_lossy()).to_owned());
            match (wanted.into_iter().next(), wrong_name) {
                (Some(path), _) => on_drop(path.to_string_lossy().into_owned()),
                (None, Some(name)) => {
                    let what = if wants_folder {
                        "是文件，不是文件夹"
                    } else {
                        "是文件夹，不是文件"
                    };
                    toast(format!("{name} {what}"))
                        .kind(ToastKind::Error)
                        .show();
                }
                (None, None) => {}
            }
        })
        .child(
            when(
                move || path.with(String::is_empty),
                move || placeholder_text(placeholder),
            )
            .otherwise(move || field_content(path, kind, sizes)),
        )
        .child(pick_button(pick_title, on_pick))
}

/// 空字段的占位话：灰字，与有图钉时的文字左对齐
fn placeholder_text(placeholder: &'static str) -> AnyElement {
    text(placeholder)
        .text_size(st(BODY_SIZE))
        .text_color(colors::text_muted())
        .flex_1()
        .min_w(px(0.0))
        .into_element()
}

/// 有内容的字段：文件带类型图钉与行尾的体积（人读体积；文件夹写「文件夹」），文件夹只有路径。
/// 整块跟着路径信号重画——同一个字段再选一个文件，图钉、路径、体积一起换
fn field_content(path: Signal<String>, kind: FieldKind, sizes: Sizer) -> AnyElement {
    dynamic(move || {
        let shown = path.with(String::clone);
        let is_dir = Path::new(&shown).is_dir();
        let art = if is_dir { Art::Folder } else { Art::File };
        view()
            .flex_row()
            .items_center()
            .gap(sp(FIELD_GAP))
            .flex_1()
            .min_w(px(0.0))
            .child(when(
                move || kind == FieldKind::File,
                move || art.view(FIELD_ART_SIZE),
            ))
            // 路径完整显示，放不下就换行——不截断、不分色
            .child(parts::path_cell(shown.clone()))
            .child(when(
                move || kind == FieldKind::File,
                move || {
                    text(sizes.label(shown.clone(), is_dir))
                        .font_family(crate::assets::MONO)
                        .text_size(st(SIZE_LABEL_SIZE))
                        .text_color(colors::text_muted())
                        .flex_none()
                        .into_element()
                },
            ))
            .into_element()
    })
    .into_element()
}

/// 字段尾部的「选择」钮（文件夹图标 +「选择」，灰字无底）：悬停浅底、按下加深
fn pick_button(pick_title: &'static str, on_pick: impl Fn() + 'static) -> impl IntoElement {
    let inset = scale::f(PICK_INSET);
    let height = scale::f(PICK_HEIGHT);
    let radius = scale::f(PICK_RADIUS);
    let padding_x = scale::f(PICK_PADDING_X);
    button()
        .variant(ButtonVariant::Ghost)
        .size(Size::Sm)
        .icon(IconName::Folder)
        .accessibility_label(pick_title)
        .on_press(move |_: &_| on_pick())
        .app_class(Some(
            format!(
                "mr-[{inset:.0}px] h-[{height:.0}px] shrink-0 cursor-pointer rounded-[{radius:.0}px] px-[{padding_x:.0}px]"
            )
            .into(),
        ))
        .child(
            text(PICK_LABEL)
                .text_size(st(BODY_SIZE))
                .font_weight(FontWeight::NORMAL)
                .text_color(colors::text_muted()),
        )
}

/// 「在 Finder 中显示」钮：描边灰字，点开文件管理器并选中产物
pub(crate) fn reveal_button(path: impl Fn() -> String + 'static) -> impl IntoElement {
    bordered_button(
        parts::reveal_label(),
        REVEAL_HEIGHT,
        REVEAL_PADDING_X,
        REVEAL_RADIUS,
        BODY_SIZE,
        move || parts::reveal(path()),
    )
}

/// 文件态结果行：成功 = 对钩 + 产物与附言 +「在 Finder 中显示」钮；失败 = 红叉 + 原因
pub(crate) fn result_row(result: ToolResult) -> AnyElement {
    if result.error.is_empty() {
        let path = result.output.clone();
        return feedback_row(Art::Done, FEEDBACK_TOP)
            .child(
                text(result.summary())
                    .text_size(st(BODY_SIZE))
                    .text_color(colors::text_muted())
                    .flex_1()
                    .min_w(px(0.0)),
            )
            .child(reveal_button(move || path.clone()))
            .into_element();
    }
    feedback_row(Art::Error, FEEDBACK_TOP)
        .child(danger_text(move || result.error.clone()))
        .into_element()
}

/// 错误行：红叉 + 原因（原因跟着状态变）；`top` 是与上面的控件之间留的白
pub(crate) fn error_row(reason: impl Fn() -> String + 'static, top: f32) -> impl IntoElement {
    feedback_row(Art::Error, top).child(danger_text(reason))
}

/// 结果行 / 错误行的外壳：图标 + 文字
fn feedback_row(art: Art, top: f32) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(sp(FEEDBACK_GAP))
        .mt(sp(top))
        .child(art.view(FEEDBACK_ART_SIZE))
}

/// 一句会换行的红字
fn danger_text(reason: impl Fn() -> String + 'static) -> impl IntoElement {
    text(reason)
        .text_size(st(BODY_SIZE))
        .text_color(colors::danger())
        .flex_1()
        .min_w(px(0.0))
}

/// 提醒条：一整行浅黄底的圆角横幅 + 提醒图标 + 一句会换行的话——有的事得在动手之前说明白
/// （图片压缩只压得了 JPG），裸文字一行不够醒目。`top` 是与上面的控件之间留的白
pub(crate) fn warning_row(reason: impl Fn() -> String + 'static, top: f32) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(FEEDBACK_GAP))
        .mt(sp(top))
        .py(sp(WARNING_PAD_Y))
        .px(sp(WARNING_PAD_X))
        .rounded(sp(WARNING_RADIUS))
        .bg(colors::warning().opacity(WARNING_TINT))
        .child(
            Icon::Warning
                .view()
                .size(sp(WARNING_ART_SIZE))
                .text_color(colors::warning()),
        )
        .child(
            text(reason)
                .text_size(st(SIZE_LABEL_SIZE))
                .flex_1()
                .min_w(px(0.0)),
        )
}

/// 工具页的主行动行：跑着的时候按钮旁显示「处理中…」；主按钮要就绪、而且没有在跑才点得动
pub(crate) fn tool_cta(
    label: &'static str,
    ready: impl Fn() -> bool + 'static,
    running: Signal<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    tool_cta_named(None, label, ready, running, on_press)
}

/// 同 [`tool_cta`]，主按钮另带一个无障碍名（钮上的字与侧栏的页名同名时用）
pub(crate) fn tool_cta_named(
    name: Option<&'static str>,
    label: &'static str,
    ready: impl Fn() -> bool + 'static,
    running: Signal<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    parts::cta_row()
        .child(when(
            move || running.get(),
            move || {
                text(RUNNING_LABEL)
                    .text_size(st(BODY_SIZE))
                    .text_color(colors::text_muted())
                    .flex_1()
                    .into_element()
            },
        ))
        .child(parts::primary_cta_named(
            name,
            label,
            move || ready() && !running.get(),
            on_press,
        ))
}

/// 描边小钮（清除 / 复制）：灰字，悬停浅底、按下加深
pub(crate) fn small_button(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    bordered_button(
        label,
        SMALL_HEIGHT,
        SMALL_PADDING_X,
        SMALL_RADIUS,
        SIZE_LABEL_SIZE,
        on_press,
    )
}

/// 描边小复制钮：点后写系统剪贴板，提示语由调用方给（「已复制哈希值」…）
pub(crate) fn small_copy_button(
    content: impl Fn() -> String + 'static,
    said: &'static str,
) -> impl IntoElement {
    bordered_button(
        "复制",
        SMALL_HEIGHT,
        SMALL_PADDING_X,
        SMALL_RADIUS,
        SIZE_LABEL_SIZE,
        move || parts::copy_showing(content(), said),
    )
}

/// 描边小钮的公共外壳：刻录页的「刷新」与下拉同高，也从这里出
pub(crate) fn bordered_button(
    label: &'static str,
    height: f32,
    padding_x: f32,
    radius: f32,
    font_size: f32,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let height = scale::f(height);
    let padding_x = scale::f(padding_x);
    let radius = scale::f(radius);
    button()
        .variant(ButtonVariant::Outline)
        .on_press(move |_: &_| on_press())
        .app_class(Some(
            format!(
                "h-[{height:.0}px] shrink-0 cursor-pointer rounded-[{radius:.0}px] px-[{padding_x:.0}px]"
            )
            .into(),
        ))
        .hover(|style| style.bg(colors::surface_hover()))
        .active(|style| style.bg(parts::pressed_shade()))
        .child(
            text(label)
                .text_size(st(font_size))
                .font_weight(FontWeight::NORMAL)
                .text_color(colors::text_muted()),
        )
}

/// 通栏靠左的文字钮（看着是链接）：生成密钥的结果卡里「点文件名 = 复制全路径」。悬停浅底、
/// 按下加深
pub(crate) fn text_link_button(
    shown: impl Fn() -> String + 'static,
    button_label: &'static str,
    height: f32,
    font_size: f32,
    ink: AdaptiveColor,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let height = scale::f(height);
    let radius = scale::f(PICK_RADIUS);
    let padding_x = scale::f(PICK_PADDING_X);
    button()
        .variant(ButtonVariant::Ghost)
        .accessibility_label(button_label)
        .on_press(move |_: &_| on_press())
        .app_class(Some(
            format!(
                "w-full h-[{height:.0}px] cursor-pointer justify-start rounded-[{radius:.0}px] px-[{padding_x:.0}px]"
            )
            .into(),
        ))
        .hover(|style| style.bg(colors::surface_hover()))
        .active(|style| style.bg(parts::pressed_shade()))
        .child(
            text(shown)
                .text_size(st(font_size))
                .font_weight(FontWeight::NORMAL)
                .text_color(ink)
                .flex_1()
                .min_w(px(0.0)),
        )
}

/// 一枚胶囊（Base64 历史卡的头行、Office 引擎清单里「只管 PPT」的族徽标）。文字当场拷走，
/// 返回的东西不借用 `label`
pub(crate) fn pill(
    label: &str,
    fill: AdaptiveColor,
    ink: AdaptiveColor,
) -> impl IntoElement + 'static {
    chip(label, fill, ink, PILL_PAD_Y, PILL_PAD_X, PILL_RADIUS, false)
}

/// 算法徽标（哈希结果卡的头行）：等宽字、浅灰底
pub(crate) fn algo_badge(label: &str) -> impl IntoElement + 'static {
    chip(
        label,
        colors::surface_hover(),
        colors::text_muted(),
        BADGE_PAD_Y,
        BADGE_PAD_X,
        BADGE_RADIUS,
        true,
    )
}

/// 一枚小胶囊
fn chip(
    label: &str,
    fill: AdaptiveColor,
    ink: AdaptiveColor,
    pad_y: f32,
    pad_x: f32,
    radius: f32,
    mono: bool,
) -> impl IntoElement + 'static {
    let label = label.to_owned();
    let mut caption = text(move || label.clone())
        .text_size(st(PILL_FONT_SIZE))
        .text_color(ink);
    if mono {
        caption = caption.font_family(crate::assets::MONO);
    }
    view()
        .flex_none()
        .py(sp(pad_y))
        .px(sp(pad_x))
        .rounded(sp(radius))
        .bg(fill)
        .child(caption)
}

/// 24 见方的图标钮（历史卡的删除）：无底，悬停与按下各有一档反馈——颜色由调用方给
#[allow(clippy::too_many_arguments)]
pub(crate) fn icon_button(
    icon: Icon,
    icon_size: f32,
    icon_color: AdaptiveColor,
    hover: AdaptiveColor,
    pressed: AdaptiveColor,
    label: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let side = scale::f(24.0);
    button()
        .variant(ButtonVariant::Ghost)
        .icon_only(true)
        .accessibility_label(label.into())
        .on_press(move |_: &_| on_press())
        .app_class(Some(
            format!("w-[{side:.0}px] h-[{side:.0}px] shrink-0 cursor-pointer rounded-md").into(),
        ))
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(pressed))
        .child(icon.view().size(sp(icon_size)).text_color(icon_color))
}

/// 一行开关：左列是名与提示（提示可以跟着状态变）；`name` 是开关的无障碍名（钮上没有字，得另给）
pub(crate) fn switch_row(
    label: &'static str,
    hint: impl Fn() -> String + 'static,
    name: &'static str,
    checked: Signal<bool>,
) -> impl IntoElement {
    parts::setting_row_with(
        label,
        hint,
        switch()
            // 可点的东西手型（组件库缺省是箭头）
            .cursor(Cursor::Pointer)
            .checked(move || checked.get())
            .on_change(move |on: &bool| checked.set(*on))
            .accessibility_label(name),
    )
}

/// 下拉：`options` 是（值，显示文字）；`current` 报此刻选的值，选了别的调 `choose`
pub(crate) fn dropdown(
    label: &'static str,
    options: &'static [(&'static str, &'static str)],
    min_width: f32,
    current: impl Fn() -> String + Clone + 'static,
    choose: impl Fn(&str) + 'static,
) -> impl IntoElement {
    select()
        .items(
            options
                .iter()
                .map(|(value, shown)| SelectItem::new(*value, *shown))
                .collect::<Vec<SelectItem>>(),
        )
        .value(move || Some(SharedString::from(current())))
        .on_change(move |chosen: &Option<SharedString>| {
            if let Some(chosen) = chosen.as_deref() {
                choose(chosen);
            }
        })
        .accessibility_label(label)
        // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
        .trigger_style(|style| style.cursor(Cursor::Pointer))
        .app_class(Some(
            format!("min-w-[{:.0}px]", scale::f(min_width)).into(),
        ))
}

/// 弹系统的选择框挑一个文件。选择框开着的时候页面可能被换掉：选中的结果照样交给 `take`
pub(crate) fn pick_file(title: &'static str, take: impl Fn(String) + 'static) {
    // spawn_detached：页面被换掉之后选择框的结果还有人接
    spawn_detached(async move {
        match pick_paths(OpenDialog::files().title(title)).await {
            Ok(Some(paths)) => {
                for path in paths {
                    take(path.to_string_lossy().into_owned());
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("选择文件没成：{error}"),
        }
    });
}

/// 弹系统的选择框挑一个目录
pub(crate) fn pick_folder(title: &'static str, take: impl Fn(String) + 'static) {
    spawn_detached(async move {
        match pick_paths(OpenDialog::folders().title(title)).await {
            Ok(Some(paths)) => {
                for path in paths {
                    take(path.to_string_lossy().into_owned());
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("选择目录没成：{error}"),
        }
    });
}

/// 弹系统的选择框挑几个文件（可多选）；一个都没选就不打扰 `take`
pub(crate) fn pick_files(title: &'static str, take: impl Fn(Vec<PathBuf>) + 'static) {
    spawn_detached(async move {
        match pick_paths(OpenDialog::files().multiple(true).title(title)).await {
            Ok(Some(paths)) if !paths.is_empty() => take(paths),
            Ok(_) => {}
            Err(error) => log::warn!("选择文件没成：{error}"),
        }
    });
}
