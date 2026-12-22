//! Base64 页：一个输入框、两个方向的钮；跑完输入即清空，结果进历史卡片（新在前）——
//! 点卡片里的原文 / 结果即复制。

use nsh_core::prelude::*;
use nsh_longbridge::{ButtonVariant, button, textarea};

use crate::ui::colors;
use crate::ui::icons::Icon;
use crate::ui::parts::{self, BODY_SIZE, SIZE_LABEL_SIZE};
use crate::ui::scale::{self, sp, st};
use crate::ui::toolkit::{self, FEEDBACK_TOP};

/// 输入框的占位话
const INPUT_PLACEHOLDER: &str = "请输入要编码或解码的内容";

/// 两个方向的钮
const ENCODE_LABEL: &str = "文本 → Base64";
const DECODE_LABEL: &str = "Base64 → 文本";

/// 引擎的子命令
const ENCODE_VERB: &str = "encode";
const DECODE_VERB: &str = "decode";

/// 历史卡头行里的方向名
const ENCODE_NAME: &str = "Encode";
const DECODE_NAME: &str = "Decode";

/// 点了之后的话
const COPIED_FROM: &str = "已复制原文";
const COPIED_TO: &str = "已复制结果";
const CLEAR_LABEL: &str = "清除";

/// 输入框：三行到八行封顶（再长在框里滚动）；输入区的上距、状态行与框之间
const INPUT_MIN_HEIGHT: f32 = 66.0;
const INPUT_MAX_HEIGHT: f32 = 156.0;
const INPUT_TOP: f32 = 12.0;
const INPUT_GAP: f32 = 6.0;

/// 历史卡：上距、头行的内边距与行内距离、正文行的内边距
const CARD_TOP: f32 = 12.0;
const HEAD_PAD_Y: f32 = 6.0;
const HEAD_PAD_X: f32 = 10.0;
const HEAD_GAP: f32 = 8.0;
const ROW_PAD_Y: f32 = 8.0;
const ROW_PAD_X: f32 = 10.0;

/// 方向胶囊的底色：编码是品牌蓝 12%，解码是灰字 10%
const ENCODING_TINT: f32 = 0.12;
const DECODING_TINT: f32 = 0.10;

/// 结果行的底色：悬停底色 45%
const RESULT_TINT: f32 = 0.45;

/// 删除钮里红叉的边长
const CROSS_SIZE: f32 = 8.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "Base64 页的状态由根组件交下来";

/// 一条转换记录
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// 送进去的原文
    pub from: String,
    /// 得到的结果
    pub to: String,
    /// 文本 → Base64；否则是 Base64 → 文本
    pub encoded: bool,
}

/// Base64 页的状态
#[derive(Clone, Copy)]
pub struct Base64State {
    /// 输入框里的内容
    pub input: Signal<String>,
    pub running: Signal<bool>,
    pub error: Signal<String>,
    /// 历史卡片：新的在前
    pub history: Signal<Vec<Record>>,
}

impl Base64State {
    /// 空的：没有输入、没有历史
    pub fn new() -> Self {
        Base64State {
            input: signal(String::new()),
            running: signal(false),
            error: signal(String::new()),
            history: signal(Vec::new()),
        }
    }

    /// 转换输入框里的内容。跑完记一条历史、输入框清空——清的是送出去的那一份：等的这段时间里
    /// 用户又改了字，新写的留着
    pub fn convert(&self, encode: bool) {
        let input = self.input.with_untracked(|input| input.trim().to_owned());
        if input.is_empty() {
            return;
        }
        let state = *self;
        state.running.set(true);
        state.error.set(String::new());
        super::run_text(
            vec!["base64".to_owned(), verb(encode).to_owned()],
            Some(input.clone().into_bytes()),
            move |result| {
                state.running.set(false);
                match result {
                    // 没出错也没有输出：不留空记录，输入照旧
                    Ok(text) if text.is_empty() => {}
                    Ok(text) => {
                        state.history.update(|history| {
                            history.insert(
                                0,
                                Record {
                                    from: input.clone(),
                                    to: text,
                                    encoded: encode,
                                },
                            );
                        });
                        if state
                            .input
                            .with_untracked(|current| current.trim() == input)
                        {
                            state.input.set(String::new());
                        }
                    }
                    Err(reason) => state.error.set(reason),
                }
            },
        );
    }

    /// 清空输入框
    pub fn clear_input(&self) {
        self.input.set(String::new());
    }

    /// 删掉一条历史
    pub fn remove(&self, index: usize) {
        self.history.update(|history| {
            if index < history.len() {
                history.remove(index);
            }
        });
    }
}

/// 子命令名
fn verb(encode: bool) -> &'static str {
    if encode { ENCODE_VERB } else { DECODE_VERB }
}

/// Base64 页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<Base64State>().expect(NO_STATE);
    let ready = move || !state.input.with(|input| input.trim().is_empty());
    parts::scroll_page(
        view()
            .child(toolkit::lead_text(
                "文本 ⇄ Base64，点击历史卡片里的内容即可复制",
            ))
            .child(
                view()
                    .mt(sp(INPUT_TOP))
                    .gap(sp(INPUT_GAP))
                    .child(status_row(state))
                    .child(input_area(state)),
            )
            .child(
                parts::cta_row()
                    .child(parts::primary_cta(ENCODE_LABEL, ready, move || {
                        state.convert(true)
                    }))
                    .child(parts::primary_cta(DECODE_LABEL, ready, move || {
                        state.convert(false)
                    })),
            )
            .child(when(
                move || !state.error.with(String::is_empty),
                move || toolkit::error_row(move || state.error.get(), FEEDBACK_TOP),
            ))
            .child(dynamic(move || {
                let cards: Vec<AnyElement> = state.history.with(|history| {
                    history
                        .iter()
                        .enumerate()
                        .map(|(index, record)| card(state, index + 1, record))
                        .collect()
                });
                view().children(cards).into_element()
            })),
    )
}

/// 状态行：「已输入 N」+ 有字时的「清除」
fn status_row(state: Base64State) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .child(
            text(move || format!("已输入 {}", state.input.with(|input| input.chars().count())))
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
        .child(view().flex_1())
        .child(when(
            move || !state.input.with(String::is_empty),
            move || toolkit::small_button(CLEAR_LABEL, move || state.clear_input()),
        ))
}

/// 输入框
fn input_area(state: Base64State) -> impl IntoElement {
    let min_h = scale::f(INPUT_MIN_HEIGHT);
    let max_h = scale::f(INPUT_MAX_HEIGHT);
    textarea()
        .value(move || Some(state.input.get().into()))
        .on_change(move |text: &String| state.input.set(text.clone()))
        .placeholder(INPUT_PLACEHOLDER)
        .accessibility_label(INPUT_PLACEHOLDER)
        .app_class(Some(
            format!("min-h-[{min_h:.0}px] max-h-[{max_h:.0}px]").into(),
        ))
}

/// 一张历史卡：头行（序号 + 方向胶囊 + 计数 + 删除）+ 原文行 + 结果行
fn card(state: Base64State, number: usize, record: &Record) -> AnyElement {
    parts::card()
        .mt(sp(CARD_TOP))
        .overflow_hidden()
        .child(head_row(state, number, record))
        .child(copy_row(
            record.from.clone(),
            number,
            "原文",
            COPIED_FROM,
            false,
        ))
        .child(copy_row(record.to.clone(), number, "结果", COPIED_TO, true))
        .into_element()
}

/// 头行：序号 + 方向胶囊 +「原文 N / 结果 M」+ 删除钮
fn head_row(state: Base64State, number: usize, record: &Record) -> AnyElement {
    let (name, fill, ink) = if record.encoded {
        (
            ENCODE_NAME,
            colors::accent().opacity(ENCODING_TINT),
            colors::accent(),
        )
    } else {
        (
            DECODE_NAME,
            colors::text_muted().opacity(DECODING_TINT),
            colors::text_muted(),
        )
    };
    let counts = format!(
        "原文 {} / 结果 {}",
        record.from.chars().count(),
        record.to.chars().count()
    );
    view()
        .flex_row()
        .items_center()
        .gap(sp(HEAD_GAP))
        .py(sp(HEAD_PAD_Y))
        .px(sp(HEAD_PAD_X))
        .border_b_1()
        .border_color(colors::border())
        .child(
            text(number.to_string())
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
        .child(toolkit::pill(name, fill, ink))
        .child(
            text(counts)
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
        .child(view().flex_1())
        .child(toolkit::icon_button(
            Icon::Cross,
            CROSS_SIZE,
            colors::danger(),
            colors::danger_hover(),
            colors::danger_pressed(),
            // 每张卡一个名：第几条说得清楚，屏幕阅读器与测试都点得到那一条
            format!("删除第 {number} 条记录"),
            move || state.remove(number - 1),
        ))
        .into_element()
}

/// 卡里的一行字：点 = 复制（第 `number` 条卡的原文 / 结果）。结果那一行带浅灰底
fn copy_row(
    content: String,
    number: usize,
    part: &'static str,
    said: &'static str,
    tinted: bool,
) -> AnyElement {
    let copied = content.clone();
    let pad_x = scale::f(ROW_PAD_X);
    let pad_y = scale::f(ROW_PAD_Y);
    view()
        .bg(move || {
            if tinted {
                colors::surface_hover().opacity(RESULT_TINT)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .child(
            button()
                .variant(ButtonVariant::Ghost)
                // 每张卡一个名：第几条、原文还是结果说得清楚，屏幕阅读器与测试都点得到那一行
                .accessibility_label(format!("复制第 {number} 条的{part}"))
                .on_press(move |_: &_| parts::copy_showing(copied.clone(), said))
                .app_class(Some(
                    format!(
                        "w-full cursor-pointer justify-start rounded-none px-[{pad_x:.0}px] py-[{pad_y:.0}px]"
                    )
                    .into(),
                ))
                .hover(|style| style.bg(colors::surface_hover()))
                .active(|style| style.bg(parts::pressed_shade()))
                .child(
                    text(content)
                        .text_size(st(BODY_SIZE))
                        .font_weight(FontWeight::NORMAL)
                        .flex_1()
                        .min_w(px(0.0)),
                ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个方向的子命令
    #[test]
    fn each_direction_names_its_verb() {
        assert_eq!(verb(true), "encode");
        assert_eq!(verb(false), "decode");
    }

    /// 计数按字符算（一个汉字、一个 emoji 都算一个）
    #[test]
    fn counts_are_characters_not_bytes() {
        assert_eq!("中文".chars().count(), 2);
        assert_eq!("aGVsbG8=".chars().count(), 8);
        assert_eq!("🎉".chars().count(), 1);
    }
}
