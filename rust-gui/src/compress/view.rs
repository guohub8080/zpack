//! 压缩台的画面。清单空着是空态邀请；有清单 = 引导行 + 清单卡（可拖拽排序）+ 参数区 +
//! 高级设置 + 主行动行。状态在 state.rs，出参计划在 plan.rs，这里只管画。

use std::path::PathBuf;

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::{
    ButtonVariant, InputGroupAlign, InputVariant, SelectItem, Size, SliderValue, ToastKind, button,
    input, input_group, input_group_addon, select, slider, textarea, toast,
};

use super::plan::{self, FORMATS, Format, MAX_LEVEL, VOLUME_PRESETS};
use super::state::CompressState;
use crate::background::spawn_detached;
use crate::format::human_size;
use crate::settings::SettingsStore;
use crate::tasks::{self, TaskSpec};
use crate::ui::colors;
use crate::ui::entry_row::input_row;
use crate::ui::fields;
use crate::ui::icons::Icon;
use crate::ui::parts::{self, BODY_SIZE, SIZE_LABEL_SIZE};
use crate::ui::reorder_list::reorder_list;
use crate::ui::scale::{self, sp, st};
use crate::validate::{VOLUME_MIN_BYTES, validate_byte_size};

/// 清单卡的上距
const LIST_TOP: f32 = 12.0;

/// 参数区的上距与行间
const PARAMS_TOP: f32 = 20.0;
const PARAM_ROW_GAP: f32 = 4.0;

/// 包名字段长到三行封顶（再长在字段里滚动）
const NAME_MAX_HEIGHT: f32 = 76.0;

/// 高级设置卡：上距、头行内边距、圆角、正文内边距
const ADVANCED_TOP: f32 = 10.0;
const ADVANCED_RADIUS: f32 = 10.0;
const ADVANCED_HEAD_PAD_Y: f32 = 10.0;
const ADVANCED_HEAD_PAD_X: f32 = 14.0;
const ADVANCED_HEAD_GAP: f32 = 8.0;
const ADVANCED_BODY_PAD_TOP: f32 = 6.0;
const ADVANCED_BODY_PAD_BOTTOM: f32 = 10.0;

/// 折叠箭头：边长、展开时转过的角度、时长
const CHEVRON_SIZE: f32 = 10.0;
const CHEVRON_OPEN_DEGREES: f32 = 180.0;
const CHEVRON_MS: f32 = 140.0;

/// 参数行里并排的控件之间
const CONTROL_GAP: f32 = 10.0;

/// 压缩级别数字的宽度
const LEVEL_LABEL_WIDTH: f32 = 14.0;

/// 分卷下拉的最小宽、自定义体积输入的最小宽
const VOLUME_SELECT_MIN_WIDTH: f32 = 130.0;
const VOLUME_INPUT_MIN_WIDTH: f32 = 120.0;

/// 分卷提示与控件行的间距
const VOLUME_HINT_TOP: f32 = 4.0;

/// 开发辅助的开关与样例清单的落点：`ZPACK_GUI_SEED=1` 时预填（截图核对用）
const SEED_ENV: &str = "ZPACK_GUI_SEED";
const SEED_DIR: &str = "/tmp/zpack-sample";

/// 样例清单：名字、字节数（稀疏文件，不写内容）、是不是目录
const SEED_SAMPLES: [(&str, u64, bool); 5] = [
    ("季度报表.xlsx", 2_097_152, false),
    ("设计稿.psd", 134_217_728, false),
    ("video-export.mp4", 301_989_888, false),
    (
        "远期交通基础设施建设项目可行性研究汇报材料-最终版-带完整附录与评审意见-请勿外传-内部资料副本20241121重编版.xlsx",
        1_048_576,
        false,
    ),
    ("资料", 0, true),
];

/// context 里该有而没有时的提示
const NO_STATE: &str = "压缩台的状态由根组件交下来";
const NO_SETTINGS: &str = "设置存储由根组件交下来";

/// 「浏览选择…」
const BROWSE_LABEL: &str = "浏览选择…";

/// 压缩台页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<CompressState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    when(
        move || state.inputs.with(Vec::is_empty),
        move || {
            parts::hero(
                "拖入文件或文件夹",
                "支持多选，默认保存在文件旁，同名自动加序号",
                Some(parts::browse_button(BROWSE_LABEL, move || browse(state)).into_element()),
            )
            .into_element()
        },
    )
    .otherwise(move || form(state, settings).into_element())
}

/// 开发辅助：`ZPACK_GUI_SEED=1` 时预填样例清单（在临时目录里造稀疏文件，不写内容）。
/// 不设这个变量时什么都不做
pub(crate) fn seed_sample_inputs() {
    if std::env::var(SEED_ENV).as_deref() != Ok("1") {
        return;
    }
    let Some(state) = use_context::<CompressState>() else {
        return;
    };
    if std::fs::create_dir_all(SEED_DIR).is_err() {
        return;
    }
    let mut paths = Vec::new();
    for (name, bytes, is_dir) in SEED_SAMPLES {
        let path = PathBuf::from(SEED_DIR).join(name);
        let made = if is_dir {
            std::fs::create_dir_all(&path).is_ok()
        } else {
            make_sparse(&path, bytes)
        };
        if made {
            paths.push(path);
        }
    }
    state.add(paths);
}

/// 造一个指定大小的稀疏文件；已经有了就不动它
fn make_sparse(path: &std::path::Path, bytes: u64) -> bool {
    if path.exists() {
        return true;
    }
    std::fs::File::create(path)
        .and_then(|file| file.set_len(bytes))
        .is_ok()
}

/// 弹系统的选择框（文件与文件夹、可多选），选中的并入清单
fn browse(state: CompressState) {
    // 选择框开着的时候页面可能被换掉：选中的结果照样进清单
    spawn_detached(async move {
        let picked = pick_paths(
            OpenDialog::files_and_folders()
                .multiple(true)
                .title("选择要压缩的文件"),
        )
        .await;
        match picked {
            Ok(Some(paths)) => state.add(paths),
            Ok(None) => {}
            Err(error) => log::warn!("选择文件没成：{error}"),
        }
    });
}

/// 弹系统的选择框挑一个目录当保存位置
fn pick_dir(state: CompressState) {
    // 同上：页面换了，选中的目录照样落进保存位置
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::folders().title("选择保存位置")).await;
        match picked {
            Ok(Some(paths)) => {
                if let Some(dir) = paths.into_iter().next() {
                    state.out_dir.assign(dir.to_string_lossy().into_owned());
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("选择保存位置没成：{error}"),
        }
    });
}

/// 有清单时的整页
fn form(state: CompressState, settings: SettingsStore) -> impl IntoElement {
    let sentence = computed(move || {
        let total = state.sizes.total(&state.inputs.with(Vec::clone));
        format!(
            "已准备的压缩归档 {} 项共 {}，可拖拽加入或",
            state.inputs.with(Vec::len),
            human_size(total)
        )
    });
    parts::scroll_page(
        view()
            .child(parts::lead_row(
                move || sentence.get(),
                parts::browse_button(BROWSE_LABEL, move || browse(state)),
            ))
            .child(list_card(state))
            .child(params(state, settings))
            .child(advanced(state))
            .child(action_row(state, settings)),
    )
}

/// 清单卡：可拖拽排序
fn list_card(state: CompressState) -> impl IntoElement {
    parts::card()
        .mt(sp(LIST_TOP))
        .overflow_hidden()
        .child(reorder_list(
            state.inputs,
            |path: &String| path.clone(),
            move |from, to| state.reorder(from, to),
            // 类型图钉 + 完整路径 + 行尾的尺寸槽（悬停时换成移出徽章）
            move |path, index| {
                input_row(state.sizes, state.inputs, path, index, move |path| {
                    state.remove(path)
                })
            },
        ))
}

/// 参数区：保存位置、包名与后缀、完成后动作——开放式两列行，直接铺在内容底上
fn params(state: CompressState, settings: SettingsStore) -> impl IntoElement {
    let default_dir = computed(move || plan::default_dir(&state.inputs.with(Vec::clone)));
    view()
        .mt(sp(PARAMS_TOP))
        .gap(sp(PARAM_ROW_GAP))
        // 保存位置：字段 + 尾部「选择」钮；空着时在下面说明默认存到哪（完整路径）
        .child(parts::setting_row(
            "保存位置",
            "默认为文件旁",
            fields::location_control(
                state.out_dir,
                "保存到文件旁",
                "保存位置",
                "选择保存位置",
                move || pick_dir(state),
                default_dir,
            ),
        ))
        // 包名 + 后缀连体字段：左边名字，右边窄的后缀下拉
        .child(parts::setting_row(
            "新压缩包名字",
            "后缀随格式",
            input_group()
                .app_class(Some("w-full".into()))
                .child(
                    textarea()
                        .value(move || Some(state.name.get().into()))
                        .on_change(move |value: &String| state.set_name(value.clone()))
                        .placeholder(move || {
                            Some(SharedString::from(format!(
                                "{}（默认）",
                                state.package_name().get()
                            )))
                        })
                        .accessibility_label("新压缩包名字")
                        .app_class(Some(
                            format!("max-h-[{:.0}px]", scale::f(NAME_MAX_HEIGHT)).into(),
                        )),
                )
                .child(
                    input_group_addon().align(InputGroupAlign::InlineEnd).child(
                        select()
                            // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
                            .trigger_style(|style| style.cursor(Cursor::Pointer))
                            .variant(InputVariant::Unstyled)
                            .size(Size::Xs)
                            .items(
                                FORMATS
                                    .into_iter()
                                    .map(|format| SelectItem::new(format.suffix(), format.suffix()))
                                    .collect::<Vec<SelectItem>>(),
                            )
                            .value(move || {
                                Some(SharedString::from(
                                    state.format.with(|format| format.suffix()),
                                ))
                            })
                            .on_change(move |chosen: &Option<SharedString>| {
                                if let Some(chosen) = chosen {
                                    state.format.set(Format::from_suffix(chosen));
                                }
                            })
                            .accessibility_label("压缩格式"),
                    ),
                ),
        ))
        .child(parts::setting_row(
            "完成后",
            "任务成功的动作",
            fields::done_policy_select(settings),
        ))
}

/// 高级设置卡：默认折叠——密码 / 分卷 / 级别收拢于此。折叠时只有灰描边勾勒轮廓，
/// 有生效项就报数；展开才现白卡
fn advanced(state: CompressState) -> impl IntoElement {
    let open = state.advanced_open;
    let active = computed(move || {
        usize::from(
            state
                .password_mode
                .with(|mode| *mode == plan::PasswordMode::Encrypt),
        ) + usize::from(
            state
                .volume_mode
                .with(|mode| *mode != plan::VolumeMode::None),
        ) + usize::from(state.level.with(|level| *level != plan::DEFAULT_LEVEL))
    });
    let chevron = animated_value(0.0);
    effect(move || {
        chevron.timing(
            if open.get() {
                CHEVRON_OPEN_DEGREES
            } else {
                0.0
            },
            CHEVRON_MS,
            Easing::EaseOut,
        );
    });
    let adv_radius = scale::f(ADVANCED_RADIUS);
    let adv_pad_x = scale::f(ADVANCED_HEAD_PAD_X);
    let adv_pad_y = scale::f(ADVANCED_HEAD_PAD_Y);
    let head_classes = move || {
        // 悬停底色的圆角随形态：折叠时四角全圆（头行独占整卡），展开时只圆上面两角
        let corners = if open.get() {
            format!("rounded-t-[{adv_radius:.0}px]")
        } else {
            format!("rounded-[{adv_radius:.0}px]")
        };
        Some(SharedString::from(format!(
            "w-full cursor-pointer justify-start px-[{adv_pad_x:.0}px] py-[{adv_pad_y:.0}px] {corners}"
        )))
    };
    view()
        .mt(sp(ADVANCED_TOP))
        .rounded(px(adv_radius))
        .border_1()
        .border_color(colors::border())
        .bg(move || {
            if open.get() {
                colors::surface()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .child(
            button()
                .variant(ButtonVariant::Ghost)
                .accessibility_label("高级设置")
                .on_press(move |_: &_| open.update(|open| *open = !*open))
                .app_class(head_classes)
                .hover(|style| style.bg(colors::surface_hover()))
                .active(|style| style.bg(parts::pressed_shade()))
                .child(
                    text("高级设置")
                        .text_size(st(BODY_SIZE))
                        .font_weight(FontWeight::NORMAL),
                )
                .child(when(
                    move || active.get() > 0 && !open.get(),
                    move || {
                        text(move || format!("已启用 {} 项", active.get()))
                            .text_size(st(SIZE_LABEL_SIZE))
                            .text_color(colors::text_muted())
                            .ml(sp(ADVANCED_HEAD_GAP))
                            .into_element()
                    },
                ))
                .child(view().flex_1())
                .child(
                    Icon::ChevronDown
                        .view()
                        .size(sp(CHEVRON_SIZE))
                        .text_color(colors::text_muted())
                        .bind_rotate(&chevron),
                ),
        )
        .child(when(open, move || advanced_body(state)))
}

/// 高级设置的正文
fn advanced_body(state: CompressState) -> impl IntoElement {
    view()
        .w_full()
        .border_t_1()
        .border_color(colors::border())
        .pt(sp(ADVANCED_BODY_PAD_TOP))
        .pb(sp(ADVANCED_BODY_PAD_BOTTOM))
        .px(sp(ADVANCED_HEAD_PAD_X))
        .child(level_row(state))
        // 添加密码：ZIP 与 7Z 支持加密（7z 连文件名一起加密），选其他格式时整行自然消失
        .child(when(
            move || state.format.with(|format| format.encryptable()),
            move || password_row(state),
        ))
        .child(volume_row(state))
}

/// 压缩级别 0–9：滑杆 + 等宽数字
fn level_row(state: CompressState) -> impl IntoElement {
    parts::setting_row(
        "压缩级别",
        "0 最快 · 9 最小",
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
                        .max(f64::from(MAX_LEVEL))
                        .step(1.0)
                        .value(move || Some(SliderValue::Single(f64::from(state.level.get()))))
                        .on_change(move |value: &SliderValue| {
                            state.level.set((value.end().round() as u8).min(MAX_LEVEL))
                        })
                        .accessibility_label("压缩级别"),
                ),
            )
            .child(
                text(move || state.level.get().to_string())
                    .font_family(crate::assets::MONO)
                    .text_size(st(BODY_SIZE))
                    .text_color(colors::text_muted())
                    .w(sp(LEVEL_LABEL_WIDTH)),
            ),
    )
}

/// 添加密码：方式下拉 + 加密态出密码框（带显示 / 隐藏的眼睛钮）
fn password_row(state: CompressState) -> impl IntoElement {
    parts::setting_row(
        "添加密码",
        "保护压缩包内容",
        view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(sp(CONTROL_GAP))
            .child(
                select()
                    // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
                    .trigger_style(|style| style.cursor(Cursor::Pointer))
                    .items(vec![
                        SelectItem::new(plan::PASSWORD_NONE_VALUE, plan::PASSWORD_NONE_LABEL),
                        SelectItem::new(plan::PASSWORD_ENCRYPT_VALUE, plan::PASSWORD_ENCRYPT_LABEL),
                    ])
                    .value(move || {
                        Some(SharedString::from(
                            state.password_mode.with(|mode| mode.select_value()),
                        ))
                    })
                    .on_change(move |chosen: &Option<SharedString>| {
                        if let Some(mode) =
                            chosen.as_deref().map(plan::PasswordMode::from_select_value)
                        {
                            state.password_mode.set(mode);
                        }
                    })
                    .accessibility_label("添加密码"),
            )
            .child(when(
                move || {
                    state
                        .password_mode
                        .with(|mode| *mode == plan::PasswordMode::Encrypt)
                },
                move || fields::password_field(state.password, "输入密码", "密码").into_element(),
            )),
    )
}

/// 分卷压缩：一个下拉（不分卷 → 各预置 → 自定义），选「自定义」才出可编辑输入；
/// 下面一行说明这个选择对产物的影响，填错了换成校验红字
fn volume_row(state: CompressState) -> impl IntoElement {
    parts::setting_row_top(
        "分卷压缩",
        "切分成多个小包",
        parts::setting_control(
            Some(volume_issue(state)),
            view()
                .w_full()
                .min_w(px(0.0))
                .items_start()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(sp(CONTROL_GAP))
                        .child(
                            select()
                                // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
                                .trigger_style(|style| style.cursor(Cursor::Pointer))
                                .items(volume_items())
                                .value(move || {
                                    Some(SharedString::from(
                                        state.volume_mode.with(|mode| mode.select_value()),
                                    ))
                                })
                                .on_change(move |chosen: &Option<SharedString>| {
                                    if let Some(mode) =
                                        chosen.as_deref().map(plan::VolumeMode::from_select_value)
                                    {
                                        state.volume_mode.set(mode);
                                    }
                                })
                                .accessibility_label("分卷压缩")
                                .app_class(Some(
                                    format!("min-w-[{:.0}px]", scale::f(VOLUME_SELECT_MIN_WIDTH))
                                        .into(),
                                )),
                        )
                        .child(when(
                            move || {
                                state
                                    .volume_mode
                                    .with(|mode| *mode == plan::VolumeMode::Custom)
                            },
                            move || {
                                input()
                                    .value(move || Some(state.volume.get().into()))
                                    .on_change(move |value: &String| {
                                        state.volume.set(value.clone())
                                    })
                                    .placeholder("如 300MB / 2GB")
                                    .accessibility_label("自定义分卷体积")
                                    .app_class(Some(
                                        format!(
                                            "flex-1 min-w-[{:.0}px]",
                                            scale::f(VOLUME_INPUT_MIN_WIDTH)
                                        )
                                        .into(),
                                    ))
                                    .into_element()
                            },
                        )),
                )
                // 没填错才说明后果；填错了红字在下面（setting_control 出的）
                .child(when(
                    move || volume_issue(state).with(String::is_empty),
                    move || {
                        text(move || state.volume_mode.with(|mode| mode.hint()))
                            .text_size(st(SIZE_LABEL_SIZE))
                            .text_color(colors::text_muted())
                            .mt(sp(VOLUME_HINT_TOP))
                            .into_element()
                    },
                )),
        ),
    )
}

/// 分卷下拉的选项：不分卷在顶、各预置在中、自定义在底
fn volume_items() -> Vec<SelectItem> {
    let mut items = vec![SelectItem::new(
        plan::VOLUME_NONE_VALUE,
        plan::VOLUME_NONE_LABEL,
    )];
    items.extend(
        VOLUME_PRESETS
            .iter()
            .map(|preset| SelectItem::new(preset.value, preset.label)),
    );
    items.push(SelectItem::new(
        plan::VOLUME_CUSTOM_VALUE,
        plan::VOLUME_CUSTOM_LABEL,
    ));
    items
}

/// 自定义分卷体积填得对不对（空串 = 没问题）：选了「自定义」才要填合法尺寸——
/// 空着的话引擎当作不分卷，界面却说自定义
fn volume_issue(state: CompressState) -> Memo<String> {
    computed(move || {
        if state
            .volume_mode
            .with(|mode| *mode == plan::VolumeMode::Custom)
        {
            validate_byte_size(&state.volume.with(String::clone), VOLUME_MIN_BYTES)
        } else {
            String::new()
        }
    })
}

/// 主行动行：取消压缩（清空清单）+ 创建压缩包
fn action_row(state: CompressState, settings: SettingsStore) -> impl IntoElement {
    let ready = volume_issue(state);
    parts::cta_row()
        .child(parts::cancel_button("取消压缩", move || state.clear()))
        .child(parts::primary_cta(
            "创建压缩包",
            move || ready.with(String::is_empty),
            move || create(state, settings),
        ))
}

/// 派发压缩任务并交给处理台
fn create(state: CompressState, settings: SettingsStore) {
    let inputs = state.inputs.with_untracked(Vec::clone);
    let format = state.format.get_untracked();
    let name = state.name.with_untracked(String::clone);
    let out_dir = state.out_dir.effective().with_untracked(String::clone);
    let Some(output) = plan::output_path(&inputs, format, &name, &out_dir, |path| path.exists())
    else {
        return;
    };
    let password = plan::effective_password(
        format,
        state.password_mode.get_untracked(),
        &state.password.with_untracked(String::clone),
    );
    let volume = state
        .volume_mode
        .get_untracked()
        .argument(&state.volume.with_untracked(String::clone));
    let spec = TaskSpec {
        title: output
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        verb: "压缩",
        args: plan::arguments(
            &inputs,
            &output,
            state.level.get_untracked(),
            &password,
            &volume,
        ),
        working_dir: None,
        folder: output
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned()),
        product: Some(output.to_string_lossy().into_owned()),
        partial_archive: Some(output),
        summarize: plan::summarize,
    };
    if let Err(reason) = tasks::launch(spec, settings.get().done_policy) {
        toast(reason).kind(ToastKind::Error).show();
    }
}
