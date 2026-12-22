//! 设置页：外观三态、界面缩放、引擎版本、引擎路径、开源仓库。

use nsh_core::prelude::*;
use nsh_longbridge::{ButtonVariant, ToastKind, button, toast};

use crate::background::spawn_detached;
use crate::settings::{SettingsStore, UiScale};
use crate::tasks;
use crate::ui::colors;
use crate::ui::parts;
use crate::ui::scale::{sp, st};
use crate::ui::toolkit;

/// 参数区上距、行与行之间
const BLOCK_TOP: f32 = 12.0;
const ROW_GAP: f32 = 4.0;

/// 页脚说明的上距
const FOOTER_TOP: f32 = 10.0;

/// 只读信息框：高、圆角、左右内边距
const BOX_HEIGHT: f32 = 32.0;
const BOX_RADIUS: f32 = 8.0;
const BOX_PADDING_X: f32 = 10.0;

/// 外观三态在段选里的名字（顺序即下标：跟随系统 / 浅色 / 深色）
const APPEARANCE_NAMES: [&str; 3] = ["跟随系统", "浅色", "深色"];

/// 设置页
pub(crate) fn page() -> impl IntoElement {
    let settings = use_context::<SettingsStore>().expect("设置存储由根组件交下来");
    let version = tasks::engine_version_text();
    parts::scroll_page(
        view()
            .mt(sp(BLOCK_TOP))
            .gap(sp(ROW_GAP))
            .child(parts::setting_row(
                "外观",
                "深浅色来源",
                appearance_control(settings),
            ))
            .child(parts::setting_row(
                "界面缩放",
                "整体文字与控件",
                scale_control(settings),
            ))
            .child(parts::setting_row(
                "引擎版本",
                "应用内嵌引擎",
                info_box(text(move || version.get()).text_size(st(parts::BODY_SIZE))),
            ))
            .child(parts::setting_row(
                "引擎路径",
                "点击复制按钮",
                engine_path_box(),
            ))
            .child(parts::setting_row(
                "开源仓库",
                "问题反馈与源码",
                info_box(
                    // 外面再包一行：链接钮自己占多宽就多宽，靠左放
                    view().flex_row().flex_1().child(repo_link()),
                ),
            ))
            .child(
                text("任务参数记忆（记住上次的格式/级别/分卷）在后续版本交付")
                    .text_size(st(parts::SIZE_LABEL_SIZE))
                    .text_color(colors::text_muted())
                    .mt(sp(FOOTER_TOP)),
            ),
    )
}

/// 外观三态：段选，选一项立刻生效并落盘
fn appearance_control(settings: SettingsStore) -> impl IntoElement {
    let mode = settings.theme_mode();
    toolkit::segmented(
        "外观",
        &APPEARANCE_NAMES,
        move || match mode.get() {
            Appearance::Light => 1,
            Appearance::Dark => 2,
            _ => 0,
        },
        move |index| {
            settings.set_theme_mode(match index {
                1 => Appearance::Light,
                2 => Appearance::Dark,
                _ => Appearance::System,
            });
        },
    )
}

/// 界面整体缩放：四档段选，选一项立刻整窗重排并落盘（亦支持 Ctrl/Cmd + +/-/0）
fn scale_control(settings: SettingsStore) -> impl IntoElement {
    let current = settings.ui_scale();
    toolkit::segmented(
        "界面缩放",
        &UiScale::LABELS,
        move || current.get().index(),
        move |index| {
            if let Some(scale) = UiScale::from_index(index) {
                settings.set_ui_scale(scale);
            }
        },
    )
}

/// 只读信息框：白底描边圆角，内容靠左、垂直居中
fn info_box(content: impl IntoElement) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(sp(BOX_HEIGHT))
        .flex_row()
        .items_center()
        .px(sp(BOX_PADDING_X))
        .py(sp(4.0))
        .bg(colors::surface())
        .border_1()
        .border_color(colors::border())
        .rounded(sp(BOX_RADIUS))
        .child(content)
}

/// 引擎在哪：找不到时红字说清楚该怎么办；找到了等宽显示完整路径，旁边一枚复制钮
fn engine_path_box() -> impl IntoElement {
    let Some(path) = tasks::engine_path() else {
        return info_box(
            text("未找到——将引擎放入应用同目录后重启（或重装）")
                .text_size(st(parts::BODY_SIZE))
                .text_color(colors::danger()),
        )
        .into_element();
    };
    let shown = path.to_string_lossy().into_owned();
    info_box(
        view()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap(sp(6.0))
            .child(
                text(shown.clone())
                    .font_family(crate::assets::MONO)
                    .text_size(st(parts::BODY_SIZE))
                    .flex_1()
                    .min_w(px(0.0)),
            )
            .child(parts::copy_button(move || shown.clone())),
    )
    .into_element()
}

/// 开源仓库链接：悬停出下划线，按下字色压深
fn repo_link() -> impl IntoElement {
    button()
        .variant(ButtonVariant::Link)
        .on_press(move |_: &_| open_repo())
        .active(|s| s.text_color(colors::accent_pressed()))
        .child(text(parts::REPO_URL.trim_start_matches("https://")).text_size(st(parts::BODY_SIZE)))
}

/// 在浏览器里打开开源仓库
fn open_repo() {
    spawn_detached(async move {
        let opened = open_url(parts::REPO_URL).await;
        if !opened {
            toast("打不开浏览器").kind(ToastKind::Error).show();
        }
    });
}
