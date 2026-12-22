//! 随机生成页：随机密码与 UUID。密码 = 长度档 + 字符集多选（四个内置字符类 +「自定义」子菜单里
//! 的五个符号分组）；UUID = 四种形态。生成结果点了即复制。
//!
//! 字符集是多选下拉（组件库的 `dropdown_menu`：勾选项点了不关菜单，「自定义」是它的子菜单）。
//! 给引擎的参数是纯函数，单测守着——五个分组合起来正好铺满全部 32 个 ASCII 符号。

use nsh_core::prelude::*;
use nsh_longbridge::{
    ButtonVariant, SelectItem, button, dropdown_menu, dropdown_menu_checkbox_item,
    dropdown_menu_separator, dropdown_menu_sub, dropdown_menu_sub_trigger, select,
};

use crate::ui::colors;
use crate::ui::icons::Icon;
use crate::ui::parts::{self, BODY_SIZE, SIZE_LABEL_SIZE};
use crate::ui::scale::{self, sp, st};
use crate::ui::toolkit;

/// 段选「密码」的下标；两个名字
pub(crate) const MODE_PASSWORD: usize = 0;
const MODE_NAMES: [&str; 2] = ["密码", "UUID"];

/// 主按钮上的两个词
const PASSWORD_CTA: &str = "生成密码";
const UUID_CTA: &str = "生成 UUID";

/// 长度档；缺省 16
const LENGTHS: [&str; 6] = ["8", "12", "16", "24", "32", "64"];
const DEFAULT_LENGTH: &str = "16";

/// UUID 的四种形态
const UUID_FORMATS: [&str; 4] = ["标准", "大写", "无连字符", "大写无连字符"];

/// UUID 的两个旗标在形态名里的字样
const UPPERCASE_MARKER: &str = "大写";
const NO_DASH_MARKER: &str = "无连字符";

/// 一项都没勾时触发器上的占位；摘要里的间隔点（不带空格——最小窗口下控位只有约 140 宽）；
/// 「自定义」那一项
const NOTHING_SELECTED: &str = "未选择";
const SUMMARY_SEPARATOR: &str = "·";
const CUSTOM_LABEL: &str = "自定义";

/// 内置字符类（顺序即菜单顺序）
struct Charset {
    /// 触发器摘要里的短名
    label: &'static str,
    /// 菜单项全名
    title: &'static str,
    /// 菜单项右侧的字符示例
    hint: &'static str,
    /// 引擎 `crypto password` 的对应旗标
    flag: &'static str,
}

const CHARSETS: [Charset; 4] = [
    Charset {
        label: "小写",
        title: "小写字母",
        hint: "a–z",
        flag: "--lower",
    },
    Charset {
        label: "大写",
        title: "大写字母",
        hint: "A–Z",
        flag: "--upper",
    },
    Charset {
        label: "数字",
        title: "数字",
        hint: "0–9",
        flag: "--digit",
    },
    Charset {
        label: "符号",
        title: "符号",
        hint: "!@#$%^&*…",
        flag: "--symbol",
    },
];

/// 「自定义」子菜单里的符号分组（顺序即菜单顺序）
struct Group {
    title: &'static str,
    /// 这一组的字符（也是菜单项右侧的示例）
    chars: &'static str,
}

const GROUPS: [Group; 5] = [
    Group {
        title: "标点",
        chars: ".,:;!?",
    },
    Group {
        title: "括号",
        chars: "()[]{}<>",
    },
    Group {
        title: "运算",
        chars: "+-=*/\\^_|~",
    },
    Group {
        title: "引号",
        chars: "'\"`",
    },
    Group {
        title: "货币等",
        chars: "$#@%&",
    },
];

/// 勾选状态的位数：四个内置类在前，五个自定义分组在后
const SELECTION_LEN: usize = CHARSETS.len() + GROUPS.len();

/// 勾选状态：四个内置类与五个自定义分组各一位
pub(crate) type Selection = [bool; SELECTION_LEN];

/// 控件的高、圆角、左右内边距；字符集触发器的封顶宽、弹出面板取紧的宽
const CONTROL_HEIGHT: f32 = 32.0;
const CONTROL_RADIUS: f32 = 8.0;
const CONTROL_PADDING_X: f32 = 10.0;
const CHARSET_MAX_WIDTH: f32 = 232.0;
const MENU_WIDTH: f32 = 180.0;

/// 长度下拉、格式下拉的最小宽
const LENGTH_MIN_WIDTH: f32 = 100.0;
const FORMAT_MIN_WIDTH: f32 = 130.0;

/// 字符集触发器里下箭头的边长
const CHEVRON_SIZE: f32 = 9.0;

/// 错误行、结果框与上面的控件之间；结果框的内边距、行内距离
const FEEDBACK_TOP: f32 = 10.0;
const RESULT_PAD_Y: f32 = 10.0;
const RESULT_PAD_X: f32 = 12.0;
const RESULT_GAP: f32 = 8.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "随机生成页的状态由根组件交下来";

/// 缺省：四个内置类全开
pub(crate) fn default_selection() -> Selection {
    let mut selection: Selection = [false; SELECTION_LEN];
    for on in selection.iter_mut().take(CHARSETS.len()) {
        *on = true;
    }
    selection
}

/// 至少勾了一项
pub(crate) fn any_selected(selection: &Selection) -> bool {
    selection.iter().any(|on| *on)
}

/// 勾了的自定义分组数
fn custom_count(selection: &Selection) -> usize {
    selection[CHARSETS.len()..].iter().filter(|on| **on).count()
}

/// 勾了的自定义分组合成的字符集（分组顺序，字符去重）；没勾是空串
pub(crate) fn custom_charset(selection: &Selection) -> String {
    let mut charset = String::new();
    for (group, on) in GROUPS.iter().zip(&selection[CHARSETS.len()..]) {
        if !*on {
            continue;
        }
        for character in group.chars.chars() {
            if !charset.contains(character) {
                charset.push(character);
            }
        }
    }
    charset
}

/// 触发器上的摘要：勾了的内置类的短名，勾了自定义分组再跟一项；间隔点不带空格。
/// 一项都没勾是「未选择」
pub(crate) fn summary(selection: &Selection) -> String {
    let mut labels: Vec<&str> = CHARSETS
        .iter()
        .zip(selection)
        .filter_map(|(charset, on)| on.then_some(charset.label))
        .collect();
    if custom_count(selection) > 0 {
        labels.push(CUSTOM_LABEL);
    }
    if labels.is_empty() {
        return NOTHING_SELECTED.to_owned();
    }
    labels.join(SUMMARY_SEPARATOR)
}

/// 「生成密码」给引擎的参数：长度 + 没勾的内置类显式关掉（引擎缺省全开）+ 自定义分组经
/// `--charset` 追加
pub(crate) fn password_arguments(length: &str, selection: &Selection) -> Vec<String> {
    let mut arguments: Vec<String> = vec![
        "crypto".to_owned(),
        "password".to_owned(),
        "--length".to_owned(),
        length.to_owned(),
    ];
    for (charset, on) in CHARSETS.iter().zip(selection) {
        if !*on {
            arguments.extend([charset.flag.to_owned(), "false".to_owned()]);
        }
    }
    let custom = custom_charset(selection);
    if !custom.is_empty() {
        arguments.extend(["--charset".to_owned(), custom]);
    }
    arguments
}

/// 「生成 UUID」给引擎的参数：按形态追加旗标
pub(crate) fn uuid_arguments(format: usize) -> Vec<String> {
    let wanted = UUID_FORMATS[format];
    let mut arguments: Vec<String> = vec!["crypto".to_owned(), "uuid".to_owned()];
    if wanted.contains(NO_DASH_MARKER) {
        arguments.push("--no-dash".to_owned());
    }
    if wanted.contains(UPPERCASE_MARKER) {
        arguments.push("--upper".to_owned());
    }
    arguments
}

/// 随机生成页的状态
#[derive(Clone, Copy)]
pub struct RandomState {
    /// 密码 / UUID：段选的下标
    pub mode: Signal<usize>,
    /// 密码长度（长度档里的一档）
    pub length: Signal<String>,
    /// 字符集的勾选
    pub selection: Signal<Selection>,
    /// UUID 的形态：下拉的下标
    pub uuid_format: Signal<usize>,
    pub running: Signal<bool>,
    pub error: Signal<String>,
    /// 生成结果
    pub output: Signal<String>,
}

impl RandomState {
    /// 缺省：密码、16 位、四个内置类全开、标准 UUID
    pub fn new() -> Self {
        RandomState {
            mode: signal(MODE_PASSWORD),
            length: signal(DEFAULT_LENGTH.to_owned()),
            selection: signal(default_selection()),
            uuid_format: signal(0),
            running: signal(false),
            error: signal(String::new()),
            output: signal(String::new()),
        }
    }

    /// 勾上 / 勾掉一项（下标：内置类在前，自定义分组在后）
    pub fn toggle(&self, index: usize) {
        self.selection
            .update(|selection| selection[index] = !selection[index]);
    }

    /// 此刻主按钮就绪：UUID 恒可生成；密码至少要勾一类
    fn ready(&self) -> bool {
        if self.mode.with(|mode| *mode == MODE_PASSWORD) {
            self.selection.with(any_selected)
        } else {
            true
        }
    }

    /// 生成。密码一类都没勾就不跑（引擎同样拒绝）
    pub fn run(&self) {
        let arguments = if self.mode.get_untracked() == MODE_PASSWORD {
            let selection = self.selection.with_untracked(|selection| *selection);
            if !any_selected(&selection) {
                return;
            }
            password_arguments(&self.length.with_untracked(String::clone), &selection)
        } else {
            uuid_arguments(self.uuid_format.get_untracked())
        };
        let state = *self;
        state.running.set(true);
        state.error.set(String::new());
        state.output.set(String::new());
        super::run_text(arguments, None, move |result| {
            state.running.set(false);
            match result {
                Ok(text) => state.output.set(text),
                Err(reason) => state.error.set(reason),
            }
        });
    }
}

/// 随机生成页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<RandomState>().expect(NO_STATE);
    parts::scroll_page(
        view()
            .child(toolkit::lead_text("随机密码与 UUID，生成后点击复制"))
            .child(toolkit::segmented(
                "生成什么",
                &MODE_NAMES,
                move || state.mode.get(),
                move |index| state.mode.set(index),
            ))
            .child(
                toolkit::params().child(
                    when(
                        move || state.mode.with(|mode| *mode == MODE_PASSWORD),
                        move || password_rows(state).into_element(),
                    )
                    .otherwise(move || uuid_row(state).into_element()),
                ),
            )
            .child(
                when(
                    move || state.mode.with(|mode| *mode == MODE_PASSWORD),
                    move || {
                        toolkit::tool_cta(
                            PASSWORD_CTA,
                            move || state.ready(),
                            state.running,
                            move || state.run(),
                        )
                    },
                )
                .otherwise(move || {
                    toolkit::tool_cta(
                        UUID_CTA,
                        move || state.ready(),
                        state.running,
                        move || state.run(),
                    )
                }),
            )
            .child(when(
                move || !state.error.with(String::is_empty),
                move || toolkit::error_row(move || state.error.get(), FEEDBACK_TOP),
            ))
            .child(when(
                move || !state.output.with(String::is_empty),
                move || result_box(state),
            )),
    )
}

/// 密码的两个参数：长度、字符集
fn password_rows(state: RandomState) -> impl IntoElement {
    view()
        .child(parts::setting_row(
            "长度",
            "密码字符数",
            length_select(state),
        ))
        .child(parts::setting_row(
            "字符集",
            "至少勾选一类",
            charset_menu(state),
        ))
}

/// 长度档下拉
fn length_select(state: RandomState) -> impl IntoElement {
    select()
        // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
        .trigger_style(|style| style.cursor(Cursor::Pointer))
        .items(
            LENGTHS
                .iter()
                .map(|length| SelectItem::new(*length, *length))
                .collect::<Vec<SelectItem>>(),
        )
        .value(move || Some(state.length.get().into()))
        .on_change(move |chosen: &Option<SharedString>| {
            if let Some(length) = chosen {
                state.length.set(length.to_string());
            }
        })
        .accessibility_label("长度")
        .app_class(Some(
            format!("min-w-[{:.0}px]", scale::f(LENGTH_MIN_WIDTH)).into(),
        ))
}

/// UUID 的形态下拉
fn uuid_row(state: RandomState) -> impl IntoElement {
    parts::setting_row(
        "格式",
        "大小写与连字符",
        select()
            // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
            .trigger_style(|style| style.cursor(Cursor::Pointer))
            .items(
                UUID_FORMATS
                    .iter()
                    .enumerate()
                    .map(|(index, format)| SelectItem::new(index.to_string(), *format))
                    .collect::<Vec<SelectItem>>(),
            )
            .value(move || Some(SharedString::from(state.uuid_format.get().to_string())))
            .on_change(move |chosen: &Option<SharedString>| {
                if let Some(index) = chosen
                    .as_deref()
                    .and_then(|chosen| chosen.parse::<usize>().ok())
                    && index < UUID_FORMATS.len()
                {
                    state.uuid_format.set(index);
                }
            })
            .accessibility_label("格式")
            .app_class(Some(
                format!("min-w-[{:.0}px]", scale::f(FORMAT_MIN_WIDTH)).into(),
            )),
    )
}

/// 字符集多选：四个内置类的勾选项 + 分隔线 +「自定义」子菜单。勾选不关菜单
fn charset_menu(state: RandomState) -> impl IntoElement {
    let mut menu = dropdown_menu()
        .trigger(charset_trigger(state))
        .content_class(format!("w-[{:.0}px]", scale::f(MENU_WIDTH)));
    for (index, charset) in CHARSETS.iter().enumerate() {
        menu = menu.child(menu_check(state, index, charset.title, charset.hint));
    }
    let mut custom =
        dropdown_menu_sub().trigger(dropdown_menu_sub_trigger().child(CUSTOM_LABEL).child(
            dynamic(move || {
                let count = custom_count(&state.selection.with(|selection| *selection));
                (count > 0).then(|| mono_hint(&format!("{count} 组")))
            }),
        ));
    for (offset, group) in GROUPS.iter().enumerate() {
        custom = custom.child(menu_check(
            state,
            CHARSETS.len() + offset,
            group.title,
            group.chars,
        ));
    }
    menu.child(dropdown_menu_separator()).child(custom)
}

/// 一个勾选项：读着状态的这一位，点了翻转；右侧带一行等宽小字
fn menu_check(
    state: RandomState,
    index: usize,
    title: &'static str,
    hint: &'static str,
) -> impl IntoElement {
    dropdown_menu_checkbox_item()
        .checked(move || state.selection.with(|selection| selection[index]))
        .close_on_select(false)
        .on_change(move |_: &bool| state.toggle(index))
        .child(title)
        .child(mono_hint(hint))
}

/// 菜单项右侧的等宽小字（字符示例 / 分组数）
fn mono_hint(hint: &str) -> AnyElement {
    text(hint.to_owned())
        .font_family(crate::assets::MONO)
        .text_size(st(SIZE_LABEL_SIZE))
        .text_color(colors::text_muted())
        .into_element()
}

/// 字符集下拉的触发器：摘要（没勾是灰色的「未选择」）+ 下箭头；占满控位、封顶，长了在框里截断
fn charset_trigger(state: RandomState) -> impl IntoElement {
    let max_w = scale::f(CHARSET_MAX_WIDTH);
    let radius = scale::f(CONTROL_RADIUS);
    let pad_x = scale::f(CONTROL_PADDING_X);
    button()
        .variant(ButtonVariant::Outline)
        .accessibility_label("字符集")
        .app_class(Some(
            format!(
                "w-full max-w-[{max_w:.0}px] justify-start cursor-pointer rounded-[{radius:.0}px] px-[{pad_x:.0}px]"
            )
            .into(),
        ))
        .h(sp(CONTROL_HEIGHT))
        .bg(colors::surface())
        .hover(|style| style.bg(colors::surface_hover()))
        .active(|style| style.bg(parts::pressed_shade()))
        .child(
            text(move || summary(&state.selection.get()))
                .text_size(st(BODY_SIZE))
                .font_weight(FontWeight::NORMAL)
                .text_color(move || {
                    if state.selection.with(any_selected) {
                        colors::text()
                    } else {
                        colors::text_muted()
                    }
                })
                .flex_1()
                .min_w(px(0.0)),
        )
        .child(
            Icon::ChevronDown
                .view()
                .size(sp(CHEVRON_SIZE))
                .text_color(colors::text_muted()),
        )
}

/// 结果框：等宽字的结果 + 复制钮
fn result_box(state: RandomState) -> impl IntoElement {
    parts::card()
        .mt(sp(FEEDBACK_TOP))
        .px(sp(RESULT_PAD_X))
        .py(sp(RESULT_PAD_Y))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(sp(RESULT_GAP))
                .child(
                    text(move || state.output.get())
                        .font_family(crate::assets::MONO)
                        .text_size(st(BODY_SIZE))
                        .flex_1()
                        .min_w(px(0.0)),
                )
                .child(parts::copy_button(move || state.output.get())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 缺省四个内置类全开；摘要按菜单顺序列短名，间隔点不带空格；勾了自定义分组再跟一项；
    /// 一项都没勾是「未选择」
    #[test]
    fn the_summary_lists_what_is_checked() {
        let mut selection = default_selection();
        assert_eq!(summary(&selection), "小写·大写·数字·符号");
        assert!(any_selected(&selection));

        selection[1] = false;
        selection[CHARSETS.len() + 2] = true;
        assert_eq!(summary(&selection), "小写·数字·符号·自定义");
        assert_eq!(custom_count(&selection), 1);

        selection = [false; SELECTION_LEN];
        assert_eq!(summary(&selection), "未选择");
        assert_eq!(custom_count(&selection), 0);
        assert!(!any_selected(&selection));
    }

    /// 五个分组合起来正好铺满全部 32 个 ASCII 符号——不重不漏
    #[test]
    fn the_custom_groups_cover_every_ascii_symbol() {
        const EVERY_SYMBOL: &str = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";

        let all: String = custom_charset(&[true; SELECTION_LEN]);
        let mut covered: Vec<char> = all.chars().collect();
        covered.sort_unstable();
        let mut wanted: Vec<char> = EVERY_SYMBOL.chars().collect();
        wanted.sort_unstable();
        assert_eq!(covered, wanted);
        assert_eq!(all.chars().count(), 32, "没有重复");
    }

    /// 自定义分组合成的字符集按分组顺序、去掉分组之间重复的字符
    #[test]
    fn the_custom_charset_follows_the_group_order() {
        let mut selection: Selection = [false; SELECTION_LEN];
        selection[CHARSETS.len() + 3] = true;
        selection[CHARSETS.len()] = true;
        assert_eq!(
            custom_charset(&selection),
            ".,:;!?'\"`",
            "按分组顺序合成，不按勾选的先后"
        );
        assert_eq!(custom_charset(&default_selection()), "");
    }

    /// 密码参数：长度 + 没勾的内置类显式关掉 + 自定义分组经 --charset 追加
    #[test]
    fn password_arguments_switch_off_what_is_not_checked() {
        assert_eq!(
            password_arguments("16", &default_selection()),
            strings(&["crypto", "password", "--length", "16"])
        );
        let mut selection = default_selection();
        selection[0] = false;
        selection[3] = false;
        assert_eq!(
            password_arguments("24", &selection),
            strings(&[
                "crypto", "password", "--length", "24", "--lower", "false", "--symbol", "false"
            ])
        );

        selection[CHARSETS.len() + 1] = true;
        assert_eq!(
            password_arguments("8", &selection),
            strings(&[
                "crypto",
                "password",
                "--length",
                "8",
                "--lower",
                "false",
                "--symbol",
                "false",
                "--charset",
                "()[]{}<>",
            ])
        );
    }

    /// UUID 参数：四种形态各带各的旗标
    #[test]
    fn uuid_arguments_follow_the_format() {
        assert_eq!(uuid_arguments(0), strings(&["crypto", "uuid"]));
        assert_eq!(uuid_arguments(1), strings(&["crypto", "uuid", "--upper"]));
        assert_eq!(uuid_arguments(2), strings(&["crypto", "uuid", "--no-dash"]));
        assert_eq!(
            uuid_arguments(3),
            strings(&["crypto", "uuid", "--no-dash", "--upper"])
        );
    }
}
