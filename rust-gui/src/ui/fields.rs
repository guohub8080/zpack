//! 字段：「输出到哪」的目录字段、密码字段、完成后动作下拉。压缩台、解压台与后面的转换页共用——
//! 观感与反馈在一处落实，页面代码只管调用。
//!
//! 路径一律完整显示：放不下就换行，不截断、不在中间变色。

use nsh_core::prelude::*;
use nsh_longbridge::{
    ButtonVariant, IconName, InputGroupAlign, SelectItem, input, input_group, input_group_addon,
    input_group_button, input_group_password_toggle, select, textarea,
};

use super::colors;
use super::parts::{BODY_SIZE, SIZE_LABEL_SIZE};
use super::scale::{self, sp, st};
use crate::settings::{DonePolicy, SettingsStore};

/// 目录字段最多长到这么高（约三行；再长的路径在里面滚动）
const DIR_MAX_HEIGHT: f32 = 76.0;

/// 「默认：…」那一行与字段之间
const DEFAULT_DIR_TOP: f32 = 4.0;

/// 「输出到哪」字段的状态：用户填的目录，与填过没有。没填过 = 跟着默认位置走（默认位置随输入变）
#[derive(Clone, Copy)]
pub struct LocationField {
    /// 用户填的；空 = 默认
    pub value: Signal<String>,
    /// 用户填过之后才算数（清空回到默认）
    dirty: Signal<bool>,
}

impl LocationField {
    /// 空的一份（走默认）
    pub fn new() -> Self {
        LocationField {
            value: signal(String::new()),
            dirty: signal(false),
        }
    }

    /// 此刻生效的目录：填过就是它，否则空串（= 默认，由调用方按输入决定）
    pub fn effective(&self) -> Memo<String> {
        let (value, dirty) = (self.value, self.dirty);
        computed(move || {
            if dirty.get() {
                value.with(String::clone)
            } else {
                String::new()
            }
        })
    }

    /// 用户填了目录：换行符剥掉（路径里进换行就是坏路径）；清空就回到默认
    pub fn set(&self, text: String) {
        let text = text.replace(['\n', '\r'], "");
        self.dirty.set(!text.trim().is_empty());
        self.value.set(text);
    }

    /// 直接点名一个目录（选择框选中的）：算填过
    pub fn assign(&self, text: String) {
        self.value.set(text);
        self.dirty.set(true);
    }

    /// 清掉，回到默认
    pub fn clear(&self) {
        self.value.set(String::new());
        self.dirty.set(false);
    }
}

/// 字段尾部的「选择」钮（文件夹图标 +「选择」）。它钉死宽度——路径再长也挤不出字段框
pub(crate) fn pick_button(label: &'static str, on_pick: impl Fn() + 'static) -> impl IntoElement {
    input_group_addon().align(InputGroupAlign::InlineEnd).child(
        input_group_button()
            .variant(ButtonVariant::Ghost)
            // 可点的东西手型（组件库缺省是箭头）
            .cursor(Cursor::Pointer)
            .icon(IconName::Folder)
            .accessibility_label(label)
            .on_press(move |_: &_| on_pick())
            .child(
                text("选择")
                    .text_size(st(BODY_SIZE))
                    .font_weight(FontWeight::NORMAL),
            ),
    )
}

/// 设置行的控件列：目录字段（多行输入，路径完整显示、放不下就换行）+ 尾部「选择」钮；
/// 没填时下面一行「默认：…」（默认位置随输入变，所以写成完整路径）
pub(crate) fn location_control(
    field: LocationField,
    placeholder: &'static str,
    field_label: &'static str,
    pick_label: &'static str,
    on_pick: impl Fn() + 'static,
    default_dir: Memo<String>,
) -> impl IntoElement {
    let shown = field.effective();
    view()
        .flex_1()
        .min_w(px(0.0))
        .items_start()
        .child(
            input_group()
                .app_class(Some("w-full".into()))
                .child(
                    textarea()
                        .value(move || Some(shown.get().into()))
                        .on_change(move |text: &String| field.set(text.clone()))
                        .placeholder(placeholder)
                        .accessibility_label(field_label)
                        .app_class(Some(
                            format!("max-h-[{:.0}px]", scale::f(DIR_MAX_HEIGHT)).into(),
                        )),
                )
                .child(pick_button(pick_label, on_pick)),
        )
        .child(when(
            move || shown.with(String::is_empty),
            move || {
                text(move || format!("默认：{}", default_dir.get()))
                    .text_size(st(SIZE_LABEL_SIZE))
                    .text_color(colors::text_muted())
                    .mt(sp(DEFAULT_DIR_TOP))
                    .into_element()
            },
        ))
}

/// 密码字段：遮住的输入框 + 显示 / 隐藏的眼睛钮
pub(crate) fn password_field(
    password: Signal<String>,
    placeholder: &'static str,
    field_label: &'static str,
) -> impl IntoElement {
    let setter = password;
    password_field_with(
        move || password.get(),
        move |text| setter.set(text),
        placeholder,
        field_label,
    )
}

/// 同 [`password_field`]，改了字就调 `on_change`、`current` 报此刻的密码——改密码时还要做别的事的
/// 页面用（归档浏览：停手之后重新列一遍）
pub(crate) fn password_field_with(
    current: impl Fn() -> String + 'static,
    on_change: impl Fn(String) + 'static,
    placeholder: &'static str,
    field_label: &'static str,
) -> impl IntoElement {
    input_group()
        .app_class(Some("flex-1 min-w-0".into()))
        .child(
            input()
                .masked(true)
                .value(move || Some(current().into()))
                .on_change(move |text: &String| on_change(text.clone()))
                .placeholder(placeholder)
                .accessibility_label(field_label),
        )
        .child(
            input_group_addon().align(InputGroupAlign::InlineEnd).child(
                input_group_password_toggle()
                    // 可点的东西手型（组件库缺省是箭头）
                    .cursor(Cursor::Pointer)
                    .accessibility_label("显示密码"),
            ),
        )
}

/// 完成后动作下拉（无动作 / 打开文件夹）。压缩台与解压台共用同一份设置——一处改，两处同步
pub(crate) fn done_policy_select(settings: SettingsStore) -> impl IntoElement {
    select()
        // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
        .trigger_style(|style| style.cursor(Cursor::Pointer))
        .items(
            DonePolicy::ALL
                .into_iter()
                .map(|policy| SelectItem::new(policy.stored_name(), policy.label()))
                .collect::<Vec<SelectItem>>(),
        )
        .value(move || {
            Some(SharedString::from(
                settings.done_policy().with(|policy| policy.stored_name()),
            ))
        })
        .on_change(move |chosen: &Option<SharedString>| {
            if let Some(policy) = chosen.as_deref().and_then(DonePolicy::from_name) {
                settings.set_done_policy(policy);
            }
        })
        .accessibility_label("任务成功后的动作")
}
