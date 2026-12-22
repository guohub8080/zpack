//! 归档浏览的画面。没选归档是空态邀请；选了 = 引导行 + 归档卡 + 体检行 + 校验行 + 密码 / 筛选 +
//! 内容清单 + 行动行。状态在 state.rs，出参计划在 plan.rs，这里只管画。

use std::path::Path;

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::{ButtonVariant, button, input, input_group};

use super::plan::{self, Check};
use super::state::ArchiveState;
use crate::background::spawn_detached;
use crate::extract::ExtractState;
use crate::nav::{Page, Route};
use crate::paths::file_name;
use crate::ui::colors;
use crate::ui::entry_row::standalone_row;
use crate::ui::fields;
use crate::ui::icons::{Art, Icon};
use crate::ui::parts;
use crate::ui::scale::{self, sp, st};

/// 归档卡的上距
const CARD_TOP: f32 = 12.0;

/// 体检行、校验行与上一行之间；校验钮与结论之间
const PROBE_TOP: f32 = 10.0;
const CHECK_TOP: f32 = 10.0;
const CHECK_GAP: f32 = 8.0;

/// 「校验归档」钮：高、左右内边距、圆角
const CHECK_BUTTON_HEIGHT: f32 = 26.0;
const CHECK_BUTTON_PAD_X: f32 = 10.0;
const CHECK_BUTTON_RADIUS: f32 = 8.0;

/// 结论行里对钩 / 红叉的边长、与文字之间
const STATUS_ART_SIZE: f32 = 14.0;
const STATUS_GAP: f32 = 6.0;

/// 没通过的明细：上距、行间
const FAILURE_TOP: f32 = 8.0;
const FAILURE_GAP: f32 = 4.0;

/// 密码 / 筛选两行的上距与行间
const PARAMS_TOP: f32 = 16.0;
const PARAM_ROW_GAP: f32 = 4.0;

/// 内容清单卡：上距、头行上下内边距、条目行上下左右内边距、图钉与文字之间、图钉边长
const LIST_TOP: f32 = 14.0;
const HEADER_PAD_Y: f32 = 9.0;
const HEADER_PAD_X: f32 = 12.0;
const ROW_PAD_Y: f32 = 6.0;
const ROW_PAD_X: f32 = 12.0;
const ROW_GAP: f32 = 8.0;
const ROW_ART_SIZE: f32 = 12.0;

/// 加密条目名字后面的小锁
const LOCK_SIZE: f32 = 12.0;

/// 清单还没回来时体检行的话
const READING: &str = "读取中…";

/// 密码行的两种提示：没加密 / 归档里有加密条目
const PASSWORD_HINT_PLAIN: &str = "仅加密归档需要";
const PASSWORD_HINT_ENCRYPTED: &str = "归档已加密";

/// 校验钮与它的几种结论
const CHECK_LABEL: &str = "校验归档";
const CHECKING: &str = "校验中…";

/// 筛选框
const FILTER_LABEL: &str = "筛选";
const FILTER_HINT: &str = "按名字找";
const FILTER_PLACEHOLDER: &str = "名字里含什么，如 .jpg";

/// 行动行：清除、交给解压台
const CLEAR_LABEL: &str = "清除";
const EXTRACT_LABEL: &str = "解压这个归档";

/// 空归档里的一句话
const EMPTY_ARCHIVE: &str = "这个归档是空的";

/// context 里该有而没有时的提示
const NO_STATE: &str = "归档浏览的状态由根组件交下来";
const NO_EXTRACT_STATE: &str = "解压台的状态由根组件交下来";

/// 「浏览选择…」
const BROWSE_LABEL: &str = "浏览选择…";

/// 归档浏览页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<ArchiveState>().expect(NO_STATE);
    when(
        move || state.archive.with(String::is_empty),
        move || {
            parts::hero(
                "拖入归档查看内容",
                "不解压看清单、逐条校验完整性：ZIP · 7Z · RAR · TAR 系 · ISO · CAB · WIM",
                Some(parts::browse_button(BROWSE_LABEL, move || browse(state)).into_element()),
            )
            .into_element()
        },
    )
    .otherwise(move || form(state).into_element())
}

/// 弹系统的选择框挑一个压缩包
fn browse(state: ArchiveState) {
    // 选择框开着的时候页面可能被换掉：选中的结果照样落进状态
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::files().title("选择归档文件")).await;
        match picked {
            Ok(Some(paths)) => state.take_paths(paths),
            Ok(None) => {}
            Err(error) => log::warn!("选择归档没成：{error}"),
        }
    });
}

/// 选了归档时的整页
fn form(state: ArchiveState) -> impl IntoElement {
    let sentence = computed(move || {
        format!(
            "已选定归档 {}，可拖入替换，或",
            file_name(&state.archive.get())
        )
    });
    parts::scroll_page(
        view()
            .child(parts::lead_row(
                move || sentence.get(),
                parts::browse_button(BROWSE_LABEL, move || browse(state)),
            ))
            .child(archive_card(state))
            .child(probe_row(state))
            .child(check_row(state))
            .child(failure_lines(state))
            .child(params(state))
            .child(contents(state))
            .child(action_row(state)),
    )
}

/// 归档卡。换了归档整行重做——悬停的动画值是这一行自己的，不能留给下一档
fn archive_card(state: ArchiveState) -> impl IntoElement {
    parts::card()
        .mt(sp(CARD_TOP))
        .overflow_hidden()
        .child(dynamic(move || {
            let archive = state.archive.get();
            untracked(|| archive_row(state, archive))
        }))
}

/// 归档那一行：类型图钉 + 完整路径 + 行尾的体积槽（分卷集报卷数；悬停时换成移出徽章）
fn archive_row(state: ArchiveState, archive: String) -> AnyElement {
    let is_dir = Path::new(&archive).is_dir();
    let art = if is_dir { Art::Folder } else { Art::File };
    let size_label = state.sizes.label(archive.clone(), is_dir);
    let volumes = crate::extract::plan::count_volumes(&archive);
    let slot = move || {
        if volumes > 1 {
            format!("共 {volumes} 卷")
        } else {
            size_label()
        }
    };
    standalone_row(archive, art, slot, move || state.clear())
}

/// 体检行：格式、文件数、解压后的体积、归档的体积；没列成时原因照写——文件坏了是红字，
/// 「这种格式没有内容清单」照旧是灰字（不是文件的问题）
fn probe_row(state: ArchiveState) -> impl IntoElement {
    text(move || match state.listing.get() {
        Some(listing) => listing.text(),
        None => READING.to_owned(),
    })
    .text_size(st(parts::BODY_SIZE))
    .text_color(move || {
        match state.listing.with(|listing| {
            listing
                .as_ref()
                .is_some_and(|listing| !listing.error.is_empty() && !listing.has_no_listing())
        }) {
            true => colors::danger(),
            false => colors::text_muted(),
        }
    })
    .mt(sp(PROBE_TOP))
}

/// 校验行：「校验归档」钮 + 这一刻的结论（校验中 / 全部通过 / 没通过）
fn check_row(state: ArchiveState) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(CHECK_GAP))
        .mt(sp(CHECK_TOP))
        .child(check_button(state))
        .child(dynamic(move || status_line(state)))
}

/// 「校验归档」：描边钮，校验中置灰点不动。描边小钮平时是灰字，这里平时用正文色——
/// 置灰才看得出变化
fn check_button(state: ArchiveState) -> impl IntoElement {
    let running = move || state.check.with_untracked(|check| check.is_running());
    let height = scale::f(CHECK_BUTTON_HEIGHT);
    let radius = scale::f(CHECK_BUTTON_RADIUS);
    let pad_x = scale::f(CHECK_BUTTON_PAD_X);
    button()
        .variant(ButtonVariant::Outline)
        .disabled(move || state.check.with(|check| check.is_running()))
        .on_press(move |_: &_| state.run_check())
        .app_class(Some(
            format!(
                "h-[{height:.0}px] shrink-0 cursor-pointer rounded-[{radius:.0}px] px-[{pad_x:.0}px]"
            )
            .into(),
        ))
        .hover(move |style| {
            if running() {
                style
            } else {
                style.bg(colors::surface_hover())
            }
        })
        .active(move |style| {
            if running() {
                style
            } else {
                style.bg(parts::pressed_shade())
            }
        })
        .disabled_style(|style| style.opacity(1.0).text_color(colors::text_muted()))
        .child(
            text(CHECK_LABEL)
                .text_size(st(parts::BODY_SIZE))
                .font_weight(FontWeight::NORMAL),
        )
}

/// 校验的结论一行：校验中是灰字；通过是绿钩 + 绿字；没通过是红叉 + 红字（会换行）
fn status_line(state: ArchiveState) -> AnyElement {
    let (art, message, ink) = match state.check.get() {
        Check::Idle => return view().into_element(),
        Check::Running => (None, CHECKING.to_owned(), colors::text_muted()),
        Check::Passed(count) => (
            Some(Art::Done),
            format!("全部通过 · {count} 条目"),
            colors::success(),
        ),
        Check::Failed { message, .. } => (Some(Art::Error), message, colors::danger()),
    };
    view()
        .flex_row()
        .items_center()
        .gap(sp(STATUS_GAP))
        .flex_1()
        .min_w(px(0.0))
        .children(art.map(|art| art.view(STATUS_ART_SIZE)))
        .child(
            text(message)
                .text_size(st(parts::BODY_SIZE))
                .text_color(ink)
                .flex_1()
                .min_w(px(0.0)),
        )
        .into_element()
}

/// 没通过的明细：最多亮三条红字，其余的只报个数
fn failure_lines(state: ArchiveState) -> impl IntoElement {
    view().child(dynamic(move || {
        let Check::Failed { failures, .. } = state.check.get() else {
            return view().into_element();
        };
        view()
            .mt(sp(FAILURE_TOP))
            .gap(sp(FAILURE_GAP))
            .children(
                failures
                    .iter()
                    .take(plan::FAILURES_SHOWN)
                    .map(|failure| failure_line(failure.clone(), colors::danger()))
                    .collect::<Vec<_>>(),
            )
            .children(plan::unshown_failures(&failures).map(|note| {
                text(note)
                    .text_size(st(parts::SIZE_LABEL_SIZE))
                    .text_color(colors::text_muted())
            }))
            .into_element()
    }))
}

/// 一句会换行的 12 号字
fn failure_line(failure: String, ink: AdaptiveColor) -> impl IntoElement {
    text(failure)
        .text_size(st(parts::SIZE_LABEL_SIZE))
        .text_color(ink)
}

/// 参数区：密码常驻（加密头的 7z / RAR 没密码连条目都列不出，只认清单上的加密标记就把它堵在门外——
/// 加密归档在这里必须有路可走）；筛选框要条目多到一屏放不下才出
fn params(state: ArchiveState) -> impl IntoElement {
    let password_hint = computed(move || match state.listing.get() {
        Some(listing) if listing.needs_password() => PASSWORD_HINT_ENCRYPTED,
        _ => PASSWORD_HINT_PLAIN,
    });
    let listing = state.listing;
    view()
        .mt(sp(PARAMS_TOP))
        .gap(sp(PARAM_ROW_GAP))
        .child(parts::setting_row_with(
            "归档密码",
            move || password_hint.get().to_owned(),
            fields::password_field_with(
                move || state.password.get(),
                move |text| state.set_password(text),
                "输入密码",
                "归档密码",
            ),
        ))
        .child(when(
            move || {
                listing.with(|listing| {
                    listing.as_ref().is_some_and(|listing| {
                        listing.error.is_empty() && listing.entries.len() > plan::FILTER_THRESHOLD
                    })
                })
            },
            move || filter_row(state),
        ))
}

/// 筛选框：按名字（不分大小写的子串）在整份清单里找——画出来的封顶 500 条，其余的靠它
fn filter_row(state: ArchiveState) -> impl IntoElement {
    parts::setting_row(
        FILTER_LABEL,
        FILTER_HINT,
        input_group()
            .app_class(Some("flex-1 min-w-0".into()))
            .child(
                input()
                    .value(move || Some(state.query.get().into()))
                    .on_change(move |text: &String| state.set_query(text.clone()))
                    .placeholder(FILTER_PLACEHOLDER)
                    .accessibility_label(FILTER_LABEL),
            ),
    )
}

/// 内容清单卡：头行写条数（筛着的时候写「符合的 / 全部的」），条目行最多 500 条，
/// 封顶时有脚注。空归档与筛选落空各有一句话
fn contents(state: ArchiveState) -> impl IntoElement {
    let (listing, query) = (state.listing, state.query);
    view().child(dynamic(move || {
        // 画哪些行：清单与筛选词都要跟。清单本体只借不拷——十万条的包，每敲一个字拷一遍太浪费。
        // 筛选词要读成有痕的：符合的行没变（「q」→「qq」都是 0 条）时头行与那句话也要换
        let Some((visible, total, query)) = listing.with(|listing| {
            query.with(|query| {
                listing
                    .as_ref()
                    .filter(|listing| listing.error.is_empty())
                    .map(|listing| {
                        (
                            plan::visible(&listing.entries, query),
                            listing.entries.len(),
                            query.clone(),
                        )
                    })
            })
        }) else {
            return view().into_element();
        };
        let mut card = parts::card().mt(sp(LIST_TOP)).overflow_hidden().child(
            view()
                .flex_row()
                .items_center()
                .py(sp(HEADER_PAD_Y))
                .px(sp(HEADER_PAD_X))
                .border_b_1()
                .border_color(colors::border())
                .child(text(plan::header(&visible, total, &query)).text_size(st(parts::BODY_SIZE))),
        );
        if visible.rows.is_empty() {
            let note = if query.trim().is_empty() {
                EMPTY_ARCHIVE.to_owned()
            } else {
                plan::nothing_matches(&query)
            };
            return card
                .child(
                    text(note)
                        .text_size(st(parts::BODY_SIZE))
                        .text_color(colors::text_muted())
                        .py(sp(ROW_PAD_Y))
                        .px(sp(ROW_PAD_X)),
                )
                .into_element();
        }
        let last_index = visible.rows.len() - 1;
        for (row_idx, entry) in visible.rows.iter().enumerate() {
            card = card.child(content_row(entry, row_idx == last_index));
        }
        card.children(plan::footnote(&visible, &query).map(|note| {
            text(note)
                .text_size(st(parts::SIZE_LABEL_SIZE))
                .text_color(colors::text_muted())
                .py(sp(ROW_PAD_Y))
                .px(sp(ROW_PAD_X))
        }))
        .into_element()
    }))
}

/// 清单里的一条：类型图钉（文件夹 / 文件）+ 归档里的完整路径 +（加密条目的小锁）+ 行尾的体积。
/// 行不可点，所以不接指针、不做悬停
fn content_row(entry: &plan::Entry, last: bool) -> AnyElement {
    let art = if entry.is_dir { Art::Folder } else { Art::File };
    let encrypted = entry.encrypted;
    view()
        .flex_row()
        .items_center()
        .gap(sp(ROW_GAP))
        .py(sp(ROW_PAD_Y))
        .px(sp(ROW_PAD_X))
        .style_when(
            move || !last,
            |style| style.border_b_1().border_color(colors::border()),
        )
        .child(art.view(ROW_ART_SIZE))
        .child(
            text(entry.label())
                .text_size(st(parts::BODY_SIZE))
                .flex_1()
                .min_w(px(0.0)),
        )
        .children(encrypted.then(|| {
            Icon::Lock
                .view()
                .size(sp(LOCK_SIZE))
                .text_color(colors::text_muted())
        }))
        .child(
            text(entry.size_label())
                .font_family(crate::assets::MONO)
                .text_size(st(parts::SIZE_LABEL_SIZE))
                .text_color(colors::text_muted())
                .flex_none(),
        )
        .into_element()
}

/// 行动行：清除（回到空态）+ 交给解压台
fn action_row(state: ArchiveState) -> impl IntoElement {
    let extract = use_context::<ExtractState>().expect(NO_EXTRACT_STATE);
    parts::cta_row()
        .child(parts::cancel_button(CLEAR_LABEL, move || state.clear()))
        .child(parts::outline_cta(EXTRACT_LABEL, move || {
            extract_elsewhere(state, extract)
        }))
}

/// 交给解压台：归档与这里填的密码一并带过去，落在解压台那一页（内容看完了要解压，
/// 不用再选一遍）
fn extract_elsewhere(state: ArchiveState, extract: ExtractState) {
    let archive = state.archive.with_untracked(String::clone);
    if archive.is_empty() {
        return;
    }
    let password = state.password.with_untracked(String::clone);
    extract.set_archive(archive);
    if !password.is_empty() {
        extract.password.set(password);
    }
    crate::nav::route().set(Route(Page::Extract));
}
