//! 处理台：一条条任务的卡片。运行中的有进度条与「取消」，做完的有结果与「显示」；
//! 一条都没有时是空态邀请。

use nsh_core::prelude::*;
use nsh_longbridge::progress;

use crate::tasks::{self, TaskInfo, TaskState};
use crate::ui::colors;
use crate::ui::icons::{Art, Icon};
use crate::ui::parts;
use crate::ui::scale::{sp, st};

/// 清单顶部、卡片之间、卡内行间
const LIST_TOP: f32 = 14.0;
const CARD_GAP: f32 = 10.0;

/// 卡片的内边距
const CARD_PAD_Y: f32 = 14.0;
const CARD_PAD_X: f32 = 16.0;

/// 状态符号的边长
const STATUS_ART_SIZE: f32 = 11.0;

/// 状态符号与文字之间
const STATUS_GAP: f32 = 6.0;

/// 状态符号比一行文字矮：下移这么多，与首行文字的字带居中对齐
const STATUS_ART_OFFSET: f32 = 3.5;

/// 引擎还没报总量时进度百分比的占位
const PERCENT_PENDING: &str = "…";

/// 处理台页
pub(crate) fn page() -> impl IntoElement {
    let board = tasks::board();
    when(
        move || board.with(|board| board.tasks.is_empty()),
        || parts::hero("还没有任务", "从压缩台开始，或直接把文件拖进窗口", None).into_element(),
    )
    .otherwise(|| list().into_element())
}

/// 任务清单：有已结束的才出「清掉已结束」
fn list() -> impl IntoElement {
    let board = tasks::board();
    let finished = tasks::finished_count();
    parts::scroll_page(
        view()
            .gap(sp(CARD_GAP))
            .pt(sp(LIST_TOP))
            .child(when(
                move || finished.get() > 0,
                move || clear_link(finished),
            ))
            .child(each(
                move || board.with(|board| board.tasks.clone()),
                |task| task.id.clone(),
                |task, _index| task_card(task),
            )),
    )
}

/// 「清掉已结束的 N 项」
fn clear_link(finished: Memo<usize>) -> impl IntoElement {
    // 包在一行里：组件库的钮在列里会撑满整行、文字居中
    view().flex_row().child(parts::ghost_button(
        move || format!("清掉已结束的 {} 项", finished.get()),
        tasks::clear_finished,
    ))
}

/// 一张任务卡。标题完整显示（文件名不截断，放不下就换行），所以标题独占一行、
/// 行尾是这件任务此刻的动作
fn task_card(task: ReadSignal<TaskInfo>) -> impl IntoElement {
    // ID 不变：建卡时取一次快照，取消时点名
    let task_id = task.with_untracked(|task| task.id.clone());
    let state_is = |state: TaskState| move || task.with(|task| task.state == state);
    let running = state_is(TaskState::Running);
    parts::card()
        .gap(sp(CARD_GAP))
        .py(sp(CARD_PAD_Y))
        .px(sp(CARD_PAD_X))
        .child(
            view()
                .flex_row()
                .items_start()
                .gap(sp(CARD_GAP))
                .child(
                    text(move || task.with(|task| task.title.clone()))
                        .text_size(st(parts::BODY_SIZE))
                        .font_weight(FontWeight::BOLD)
                        .flex_1()
                        .min_w(px(0.0)),
                )
                .child(when(running, move || {
                    // 这个闭包每次重画都会跑：ID 克隆一份再交给钮
                    let cancel_id = task_id.clone();
                    parts::ghost_button(|| "取消".to_owned(), move || tasks::cancel(&cancel_id))
                        .into_element()
                }))
                .child(when(
                    move || {
                        task.with(|task| task.state == TaskState::Done && task.product.is_some())
                    },
                    move || {
                        let product = task.with_untracked(|task| task.product.clone());
                        parts::ghost_button(
                            || parts::reveal_label().to_owned(),
                            move || {
                                if let Some(product) = product.clone() {
                                    parts::reveal(product);
                                }
                            },
                        )
                        .into_element()
                    },
                )),
        )
        .child(when(running, move || {
            text(move || task.with(|task| task.detail.clone()))
                .text_size(st(parts::BODY_SIZE))
                .text_color(colors::text_muted())
                .into_element()
        }))
        .child(when(state_is(TaskState::Done), move || {
            status(Art::Done.view(STATUS_ART_SIZE), colors::success(), task).into_element()
        }))
        .child(when(state_is(TaskState::Failed), move || {
            status(Art::Error.view(STATUS_ART_SIZE), colors::danger(), task).into_element()
        }))
        .child(when(state_is(TaskState::Cancelled), move || {
            status(
                Icon::Cross
                    .view()
                    .size(sp(STATUS_ART_SIZE))
                    .text_color(colors::text_muted()),
                colors::text_muted(),
                task,
            )
            .into_element()
        }))
        .child(when(running, move || progress_row(task)))
}

/// 结束后的结果：状态符号 + 文字（失败原因可能很长，放不下就换行）
fn status(
    art: impl IntoElement,
    tone: AdaptiveColor,
    task: ReadSignal<TaskInfo>,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_start()
        .gap(sp(STATUS_GAP))
        .child(view().flex_none().pt(sp(STATUS_ART_OFFSET)).child(art))
        .child(
            text(move || task.with(|task| task.result.clone().unwrap_or_default()))
                .text_size(st(parts::BODY_SIZE))
                .text_color(tone)
                .flex_1()
                .min_w(px(0.0)),
        )
}

/// 运行中：进度条 + 等宽百分比。没有总量的进度条来回走
fn progress_row(task: ReadSignal<TaskInfo>) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(CARD_GAP))
        .child(
            // 进度条的取值是 0–100
            progress()
                .value(move || task.with(|task| task.percent.unwrap_or(0.0)))
                .indeterminate(move || task.with(|task| task.percent.is_none()))
                .accessibility_label("任务进度")
                .app_class(Some("flex-1".into())),
        )
        .child(
            text(move || percent_text(task.with(|task| task.percent)))
                .font_family(crate::assets::MONO)
                .text_size(st(parts::BODY_SIZE))
                .text_color(colors::text_muted()),
        )
}

/// 进度百分比的人读写法（一位小数）；没有总量时是占位
fn percent_text(percent: Option<f32>) -> String {
    match percent {
        Some(percent) => format!("{percent:.1}%"),
        None => PERCENT_PENDING.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 百分比一位小数；没有总量是占位
    #[test]
    fn percent_reads_with_one_decimal() {
        assert_eq!(percent_text(Some(68.4)), "68.4%");
        assert_eq!(percent_text(Some(0.0)), "0.0%");
        assert_eq!(percent_text(None), "…");
    }
}
