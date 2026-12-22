//! 刻录光盘页的画面。页面一直露着（清单空着也看得见有没有刻录机）：引导行 +（有清单时）清单卡 +
//! 参数区 + 主行动行。状态在 state.rs，出参计划在 plan.rs，这里只管画。

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_longbridge::{SelectItem, SliderValue, ToastKind, input, select, slider, toast};

use super::plan::{
    self, BURN_LABEL, MAX_SPEED_STEP, SPEED_LABEL_WIDTH, SPEEDS, WRITE_MODES, WriteMode,
};
use super::state::BurnState;
use crate::format::human_size;
use crate::settings::SettingsStore;
use crate::tasks::{self, TaskSpec};
use crate::ui::colors;
use crate::ui::entry_row::input_row;
use crate::ui::parts::{self, BODY_SIZE, SIZE_LABEL_SIZE};
use crate::ui::reorder_list::reorder_list;
use crate::ui::scale::{self, sp, st};
use crate::ui::toolkit;

/// 清单卡的上距
const LIST_TOP: f32 = 12.0;

/// 引导行行尾两个钮之间、参数行里并排的控件之间
const LEAD_TOOLS_GAP: f32 = 8.0;
const CONTROL_GAP: f32 = 10.0;

/// 控件下面的说明与控件之间
const NOTE_TOP: f32 = 4.0;

/// 设备下拉与写入模式下拉的最小宽
const DEVICE_SELECT_MIN_WIDTH: f32 = 240.0;
const MODE_SELECT_MIN_WIDTH: f32 = 130.0;

/// 与下拉同高的描边钮（「刷新」）：高、左右内边距、圆角
const ROW_BUTTON_HEIGHT: f32 = 32.0;
const ROW_BUTTON_PADDING_X: f32 = 10.0;
const ROW_BUTTON_RADIUS: f32 = 8.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "刻录光盘页的状态由根组件交下来";
const NO_SETTINGS: &str = "设置存储由根组件交下来";

/// 清单空着时引导句的前半句
const EMPTY_LEAD: &str = "拖入要刻录的文件、文件夹或镜像，或";

/// 引导行上的三个钮
const BROWSE_LABEL: &str = "浏览选择…";
const FOLDER_LABEL: &str = "选择文件夹…";
const CLEAR_LABEL: &str = "清空";

/// 两个选择框的标题
const FILES_PICK_TITLE: &str = "选择要刻录的文件";
const FOLDER_PICK_TITLE: &str = "选择要刻录的文件夹";

/// 参数区四行与一行开关的标签
const DEVICE_ROW_LABEL: &str = "刻录机";
const VOLUME_ROW_LABEL: &str = "卷标";
const MODE_ROW_LABEL: &str = "写入模式";
const SPEED_ROW_LABEL: &str = "刻录速度";
const ERASE_ROW_LABEL: &str = "先擦空再烧";

/// 「刷新」钮与主行动行的「清除」钮
const REFRESH_LABEL: &str = "刷新";
const CLEAR_CTA_LABEL: &str = "清除";

/// 一台刻录机都没数到时、控件下面的那句
const NO_BURNER_NOTE: &str = "接上外接刻录机后再点「刷新」";

/// 卷标输入框的占位话
const VOLUME_PLACEHOLDER: &str = "留空取文件夹的名字";

/// 卷标里存不下的字符被去掉时、控件下面的预告
const VOLUME_PREVIEW_LEAD: &str = "盘上会写成：";
const VOLUME_PREVIEW_TAIL: &str = "——只收 A-Z、0-9 和下划线";

/// 刻录光盘页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<BurnState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    // 每次进页面都重新数一遍刻录机（换过盘、插了外接光驱都跟得上）；上一回数到的先留着
    state.probe();
    let sentence = computed(move || {
        let inputs = state.inputs.with(Vec::clone);
        if inputs.is_empty() {
            EMPTY_LEAD.to_owned()
        } else {
            format!(
                "已准备的刻录内容 {} 项共 {}，可拖拽加入或",
                inputs.len(),
                human_size(state.sizes.total(&inputs))
            )
        }
    });
    let has_inputs = computed(move || state.inputs.with(|inputs| !inputs.is_empty()));
    parts::scroll_page(
        view()
            .child(parts::lead_row_with(
                move || sentence.get(),
                parts::browse_button(BROWSE_LABEL, move || {
                    toolkit::pick_files(FILES_PICK_TITLE, move |paths| state.add(paths))
                }),
                Some(lead_tools(state, has_inputs)),
            ))
            .child(when(has_inputs, move || list_card(state)))
            .child(
                toolkit::params()
                    .child(device_row(state))
                    .child(volume_row(state))
                    .child(mode_row(state))
                    .child(speed_row(state)),
            )
            // 擦空只对擦得动的盘有意义：选中的盘擦得动才出这一行
            .child(when(
                move || state.selected().is_some_and(|device| device.erasable()),
                move || erase_row(state),
            ))
            .child(action_row(state, settings)),
    )
}

/// 引导行行尾：「选择文件夹…」一直有，「清空」要有清单才出
fn lead_tools(state: BurnState, has_inputs: Memo<bool>) -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(LEAD_TOOLS_GAP))
        .child(parts::folder_button(FOLDER_LABEL, move || {
            toolkit::pick_folder(FOLDER_PICK_TITLE, move |dir| {
                state.add(vec![PathBuf::from(dir)])
            })
        }))
        .child(when(has_inputs, move || {
            parts::ghost_button(|| CLEAR_LABEL.to_owned(), move || state.clear())
        }))
        .into_element()
}

/// 清单卡：可拖拽排序
fn list_card(state: BurnState) -> impl IntoElement {
    parts::card()
        .mt(sp(LIST_TOP))
        .overflow_hidden()
        .child(reorder_list(
            state.inputs,
            |path: &String| path.clone(),
            move |from, to| state.reorder(from, to),
            move |path, index| {
                input_row(state.sizes, state.inputs, path, index, move |path| {
                    state.remove(path)
                })
            },
        ))
}

/// 刻录机：下拉（数到了才出）+「刷新」。没数到时在下面说一句接哪儿，数失败了换成红字；
/// 选中的盘没放盘、已写满时提醒一条（只提醒不拦——拦不拦由引擎定）
fn device_row(state: BurnState) -> impl IntoElement {
    let count = computed(move || state.devices.with(Vec::len));
    let failed = state.device_error;
    let issue = computed(move || {
        let reason = failed.with(String::clone);
        if reason.is_empty() || count.get() > 0 {
            String::new()
        } else {
            reason
        }
    });
    let caution = computed(move || {
        state
            .selected()
            .and_then(|device| device.caution().map(str::to_owned))
    });
    parts::setting_row_top_with(
        DEVICE_ROW_LABEL,
        move || {
            plan::device_hint(
                count.get(),
                state.probing.get(),
                !failed.with(String::is_empty),
            )
        },
        parts::setting_control(
            Some(issue),
            view()
                .w_full()
                .min_w(px(0.0))
                .items_start()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(sp(CONTROL_GAP))
                        .child(when(move || count.get() > 0, move || device_select(state)))
                        .child(toolkit::bordered_button(
                            REFRESH_LABEL,
                            ROW_BUTTON_HEIGHT,
                            ROW_BUTTON_PADDING_X,
                            ROW_BUTTON_RADIUS,
                            BODY_SIZE,
                            move || state.probe(),
                        )),
                )
                .child(when(
                    move || {
                        count.get() == 0 && !state.probing.get() && failed.with(String::is_empty)
                    },
                    move || note_row(|| NO_BURNER_NOTE.to_owned()),
                ))
                .child(when(
                    move || caution.with(|note| note.is_some()),
                    move || {
                        toolkit::warning_row(
                            move || caution.with(|note| note.clone().unwrap_or_default()),
                            NOTE_TOP,
                        )
                    },
                )),
        ),
    )
}

/// 刻录机下拉：选项绑着清单信号——数完、刷新后自己换；值是刻录机的序号
fn device_select(state: BurnState) -> impl IntoElement {
    select()
        // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
        .trigger_style(|style| style.cursor(Cursor::Pointer))
        .items(move || {
            state
                .devices
                .with(|devices| devices.iter().map(device_item).collect::<Vec<SelectItem>>())
        })
        .value(move || {
            Some(SharedString::from(
                state
                    .selected()
                    .map_or(0, |device| device.index)
                    .to_string(),
            ))
        })
        .on_change(move |chosen: &Option<SharedString>| {
            if let Some(index) = chosen
                .as_deref()
                .and_then(|chosen| chosen.parse::<usize>().ok())
                && state
                    .devices
                    .with_untracked(|devices| devices.iter().any(|device| device.index == index))
            {
                state.chosen.set(index);
            }
        })
        .accessibility_label(DEVICE_ROW_LABEL)
        .app_class(Some(
            format!("flex-1 min-w-[{:.0}px]", scale::f(DEVICE_SELECT_MIN_WIDTH)).into(),
        ))
}

/// 一台刻录机在下拉里的一项
fn device_item(device: &plan::Device) -> SelectItem {
    SelectItem::new(device.index.to_string(), device.label())
}

/// 卷标：留空引擎自己定（取文件夹的名字）。填了有存不下的字符时在下面预告盘上实际写的
/// 是什么——只预告不拦（引擎收下后清洗，也是这么写的）
fn volume_row(state: BurnState) -> impl IntoElement {
    let preview = computed(move || {
        let typed = state.volume_id.with(String::clone);
        if !plan::volume_id_is_mangled(&typed) {
            return String::new();
        }
        format!(
            "{VOLUME_PREVIEW_LEAD}{}{VOLUME_PREVIEW_TAIL}",
            plan::effective_volume_id(&typed)
        )
    });
    parts::setting_row_top(
        VOLUME_ROW_LABEL,
        "光盘的名字",
        parts::setting_control(
            None,
            view()
                .w_full()
                .min_w(px(0.0))
                .items_start()
                .child(
                    input()
                        .value(move || Some(state.volume_id.get().into()))
                        .on_change(move |text: &String| state.volume_id.set(text.clone()))
                        .placeholder(VOLUME_PLACEHOLDER)
                        .accessibility_label(VOLUME_ROW_LABEL),
                )
                .child(when(
                    move || preview.with(|preview| !preview.is_empty()),
                    move || note_row(move || preview.with(String::clone)),
                )),
        ),
    )
}

/// 写入模式：可追加 / 一次性烧录，下面一行说这个选择的后果
fn mode_row(state: BurnState) -> impl IntoElement {
    let mode = state.mode;
    parts::setting_row_top(
        MODE_ROW_LABEL,
        "封盘=不能再写",
        view()
            .w_full()
            .min_w(px(0.0))
            .items_start()
            .child(toolkit::dropdown(
                MODE_ROW_LABEL,
                &WRITE_MODES,
                MODE_SELECT_MIN_WIDTH,
                move || mode.with(|mode| mode.argument()).to_owned(),
                move |chosen: &str| mode.set(WriteMode::from_argument(chosen)),
            ))
            .child(note_row(move || mode.with(|mode| mode.hint()).to_owned())),
    )
}

/// 刻录速度：滑杆七档（自动 / 4x…48x）+ 等宽的档位名
fn speed_row(state: BurnState) -> impl IntoElement {
    parts::setting_row(
        SPEED_ROW_LABEL,
        "自动=光驱协商",
        view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(sp(CONTROL_GAP))
            .child(
                // 滑杆的长度就是它自己的宽度：外面裹一层吃满剩余空间，滑杆再把这层撑满
                view().flex_1().min_w(px(0.0)).child(
                    slider()
                        .w_full()
                        .min(0.0)
                        .max(MAX_SPEED_STEP as f64)
                        .step(1.0)
                        .value(move || Some(SliderValue::Single(state.speed.get() as f64)))
                        .on_change(move |value: &SliderValue| {
                            state
                                .speed
                                .set((value.end().round() as usize).min(MAX_SPEED_STEP));
                        })
                        .accessibility_label(SPEED_ROW_LABEL),
                ),
            )
            .child(
                text(move || SPEEDS[state.speed.get()].0.to_owned())
                    .font_family(crate::assets::MONO)
                    .text_size(st(BODY_SIZE))
                    .text_color(colors::text_muted())
                    .w(sp(SPEED_LABEL_WIDTH)),
            ),
    )
}

/// 先擦空再烧（选中的盘擦得动才出这一行）
fn erase_row(state: BurnState) -> impl IntoElement {
    toolkit::switch_row(
        ERASE_ROW_LABEL,
        move || {
            format!(
                "清空这张{}后写入",
                state
                    .selected()
                    .map_or(String::new(), |device| device.media)
            )
        },
        ERASE_ROW_LABEL,
        state.blank,
    )
}

/// 控件下面的一行说明：12 号灰字，放不下就换行
fn note_row(sentence: impl Fn() -> String + 'static) -> impl IntoElement {
    text(sentence)
        .text_size(st(SIZE_LABEL_SIZE))
        .text_color(colors::text_muted())
        .mt(sp(NOTE_TOP))
        .flex_1()
        .min_w(px(0.0))
}

/// 主行动行：清除（清空清单）+ 刻录。主按钮点不动时钮上直接写被什么挡住（缺内容还是缺刻录机）
fn action_row(state: BurnState, settings: SettingsStore) -> impl IntoElement {
    let blocker = computed(move || {
        plan::blocker(
            !state.inputs.with(Vec::is_empty),
            !state.devices.with(Vec::is_empty),
            state.probing.get(),
            !state.device_error.with(String::is_empty),
        )
        .to_owned()
    });
    parts::cta_row()
        .child(parts::cancel_button(CLEAR_CTA_LABEL, move || state.clear()))
        .child(parts::primary_cta_showing(
            None,
            move || {
                let reason = blocker.get();
                if reason.is_empty() {
                    BURN_LABEL.to_owned()
                } else {
                    reason
                }
            },
            move || blocker.with(String::is_empty),
            move || start(state, settings),
        ))
}

/// 派发刻录任务并交给处理台。刻录没有产物文件：不出「显示」，完成后也没有文件夹可开
fn start(state: BurnState, settings: SettingsStore) {
    let inputs = state.inputs.with_untracked(Vec::clone);
    let Some(device) = state.selected() else {
        return;
    };
    let spec = TaskSpec {
        title: plan::title(&inputs),
        verb: BURN_LABEL,
        args: plan::arguments(
            &inputs,
            device.index,
            state.speed.get_untracked(),
            state.mode.get_untracked(),
            state.erases(),
            &state.volume_id.with_untracked(String::clone),
        ),
        working_dir: None,
        folder: None,
        product: None,
        partial_archive: None,
        summarize: plan::summarize,
    };
    if let Err(reason) = tasks::launch(spec, settings.get().done_policy) {
        toast(reason).kind(ToastKind::Error).show();
    }
}
