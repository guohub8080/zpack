//! Office 转换页：旧格式与 WPS 文档 → OOXML（DOC / WPS → DOCX、XLS / ET → XLSX、PPT / DPS → PPTX）。
//!
//! 目标格式跟着源文件走；转换引擎是一张勾选清单——数据来自 `zpack office detect`，勾上的按勾选
//! 先后拼成 `--engine-priority`（先勾的先用，转不动自动换下一个）。勾的是**引擎**不是哪一份安装：
//! 这一族归哪份安装管由引擎自己挑（`引擎=路径` 点名的那一份引擎不按族校验，界面上不暴露）。
//! 某个引擎装了的安装不管源文件这一族时，它的勾选框灰着。
//!
//! 清单是「勾了谁」与「此刻管用吗」的合成：勾选记的是名字，源文件换了族、或者重新探测之后，
//! 还管用的才显示成勾着——不用在每次换源文件时去改勾选。

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;
use nsh_longbridge::checkbox;

use super::{launch, named_output, stem_of};
use crate::engine::Reply;
use crate::paths::{file_name, parent_dir};
use crate::settings::SettingsStore;
use crate::sniff::ContentKind;
use crate::tasks;
use crate::toolbox::failure_of;
use crate::ui::colors;
use crate::ui::fields::LocationField;
use crate::ui::icons::Art;
use crate::ui::parts::{self, SIZE_LABEL_SIZE};
use crate::ui::toolkit;

/// 引导句里的叫法
const NOUN: &str = "文档";

/// 「选择」钮与它弹出的选择框的名字
const PICK_TITLE: &str = "选择要转换的文档";

/// 主按钮上的字、任务卡上的动作名
const RUN_LABEL: &str = "转换文档";
const RUN_VERB: &str = "转换文档";

/// 引擎清单卡的标题、重新检测钮、检测中的提示
const ENGINES_TITLE: &str = "转换引擎";
const REDETECT_LABEL: &str = "重新检测";
const DETECTING_TEXT: &str = "检测中…";
const WAITING_TEXT: &str = "正在看本机装了什么…";

/// 卡下的提示：一个都没勾时点名要做什么，否则说清数字与回退
const NOTHING_CHECKED: &str = "至少勾一个转换引擎";
const ENGINES_HINT: &str = "勾上要用的，行尾的数字是使用的先后；前面的转不动自动换下一个";

/// 源文件的扩展名认不出时「目标格式」一栏的话
const UNKNOWN_TARGET: &str = "认不出这个扩展名——支持 DOC / WPS / XLS / ET / PPT / DPS";

/// 探测成功了，清单却读不出来
const DETECT_UNREADABLE: &str = "装了什么的清单读不出来";

/// 内置引擎在 `--engine-priority` 里的名字（刚进页面时缺省勾它）
const BUILTIN: &str = "builtin";

/// 引擎清单卡：上距、内边距、行与行之间、行内 图钉之后每行小字之间
const CARD_TOP: f32 = 12.0;
const CARD_PAD_Y: f32 = 12.0;
const CARD_PAD_X: f32 = 14.0;
const CARD_GAP: f32 = 10.0;
const ROW_INLINE_GAP: f32 = 10.0;
const DETAIL_TOP: f32 = 4.0;
const DETAIL_GAP: f32 = 2.0;
const DETAIL_LEFT: f32 = 24.0;

/// 引擎行下面的小字：图钉之后每行小字之间、小字与族徽标之间、安装落点等宽字的字号同提示
const DETAIL_INLINE_GAP: f32 = 6.0;

/// 用不了的原因那一行的红圆叉边长、它与字带的对齐
const NOTE_ART_SIZE: f32 = 12.0;
const NOTE_ART_TOP: f32 = 1.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "Office 转换页的状态由根组件交下来";
const NO_SETTINGS: &str = "壳的设置由根组件交下来";

/// `office detect` 里的一个引擎：它的名字与本机装了的几份
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Engine {
    /// `--engine-priority` 里写的名字
    pub name: String,
    pub label: String,
    pub installs: Vec<Install>,
    /// 有哪一族一份安装都没有时的原因；都有是空串
    pub note: String,
}

/// 本机的一份安装
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub label: String,
    /// 版本号；探不到是空串
    pub version: String,
    /// 落点（应用包或可执行文件）；内置引擎是空串
    pub path: String,
    /// 管哪一族（doc / xls / ppt）；三族都管的是 None
    pub family: Option<String>,
    /// 这台机器上这份安装能不能用来转换
    pub usable: bool,
    /// 用不了的原因；能用是空串
    pub note: String,
}

/// `office detect` 的结果 → 引擎清单（照引擎给的顺序）。没跑起来、引擎报错、信封读不出来
/// 都是失败（原因照搬，一句没留时兜底）
pub(crate) fn engines_of(outcome: Result<&Reply, &str>) -> Result<Vec<Engine>, String> {
    if let Some(reason) = failure_of(outcome) {
        return Err(reason);
    }
    let data = outcome
        .ok()
        .and_then(Reply::data_value)
        .ok_or_else(|| DETECT_UNREADABLE.to_owned())?;
    let rows = data
        .get("engines")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| DETECT_UNREADABLE.to_owned())?;
    let engines: Vec<Engine> = rows.iter().filter_map(engine_of).collect();
    if engines.is_empty() {
        return Err(DETECT_UNREADABLE.to_owned());
    }
    Ok(engines)
}

/// 信封里的一个字符串字段；没有是空串
fn text_field(value: &serde_json::Value, name: &str) -> String {
    value
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// 一行 → 引擎；没有名字的行不算
fn engine_of(value: &serde_json::Value) -> Option<Engine> {
    Some(Engine {
        name: value.get("engine")?.as_str()?.to_owned(),
        label: text_field(value, "label"),
        installs: value
            .get("installs")
            .and_then(serde_json::Value::as_array)
            .map(|installs| installs.iter().filter_map(install_of).collect())
            .unwrap_or_default(),
        note: text_field(value, "note"),
    })
}

/// 一行 → 安装；没有名字的不算
fn install_of(value: &serde_json::Value) -> Option<Install> {
    Some(Install {
        label: value.get("label")?.as_str()?.to_owned(),
        version: text_field(value, "version"),
        path: text_field(value, "path"),
        family: value
            .get("family")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        usable: value
            .get("usable")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        note: text_field(value, "note"),
    })
}

/// 源文件的族：按扩展名（doc / wps → doc，xls / et → xls，ppt / dps → ppt）；认不出是 None
fn family_of(source: &str) -> Option<&'static str> {
    let extension = Path::new(source)
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "doc" | "wps" => Some("doc"),
        "xls" | "et" => Some("xls"),
        "ppt" | "dps" => Some("ppt"),
        _ => None,
    }
}

/// 源文件该转成什么（带点的小写扩展名）；认不出是 None
fn target_extension(source: &str) -> Option<&'static str> {
    match family_of(source)? {
        "doc" => Some(".docx"),
        "xls" => Some(".xlsx"),
        _ => Some(".pptx"),
    }
}

/// 「目标格式」一栏的话：DOC → DOCX；认不出扩展名时说支持哪些
fn target_label(source: &str) -> String {
    let Some(target) = target_extension(source) else {
        return UNKNOWN_TARGET.to_owned();
    };
    let source_format = Path::new(source)
        .extension()
        .map(|extension| extension.to_string_lossy().to_uppercase())
        .unwrap_or_default();
    format!(
        "{source_format} → {}",
        target.trim_start_matches('.').to_uppercase()
    )
}

/// 这个引擎转不转得了这一族：有一份能用的安装管它。没选源文件时（`family` 是 None），有一份
/// 能用的安装就算
fn serves(engine: &Engine, family: Option<&str>) -> bool {
    engine.installs.iter().any(|install| {
        install.usable
            && install
                .family
                .as_deref()
                .is_none_or(|owned| family.is_none_or(|wanted| owned == wanted))
    })
}

/// 勾一个引擎：勾着的取消，没勾的勾到末尾（先勾的先用）
fn toggled(priority: &[String], name: &str) -> Vec<String> {
    if priority.iter().any(|picked| picked == name) {
        priority
            .iter()
            .filter(|picked| picked.as_str() != name)
            .cloned()
            .collect()
    } else {
        let mut next = priority.to_vec();
        next.push(name.to_owned());
        next
    }
}

/// 勾了的里面此刻管用的：探测得到、而且有一份能用的安装管这一族
fn retained(priority: &[String], engines: &[Engine], family: Option<&str>) -> Vec<String> {
    priority
        .iter()
        .filter(|name| {
            engines
                .iter()
                .any(|engine| &engine.name == *name && serves(engine, family))
        })
        .cloned()
        .collect()
}

/// 勾着的引擎里它排第几（1 起）；没勾是 None
fn rank_of(priority: &[String], name: &str) -> Option<usize> {
    priority
        .iter()
        .position(|picked| picked == name)
        .map(|index| index + 1)
}

/// 给引擎的 `--engine-priority`：只剩内置一个、或一个都不剩时不带（引擎缺省就是内置）
fn priority_argument(priority: &[String]) -> Option<String> {
    let only_builtin = priority.len() == 1 && priority[0] == BUILTIN;
    (!priority.is_empty() && !only_builtin).then(|| priority.join(","))
}

/// 引擎的说明只留主句：`X——怎么补救；Y——怎么补救` → `X；Y`（补救办法是给命令行看的）
fn short_note(note: &str) -> String {
    note.split('；')
        .filter_map(|segment| segment.split("——").next())
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("；")
}

/// 给引擎的参数与产物：`office convert <源> <产物>`，勾了别的引擎才带 `--engine-priority`；
/// 产物是源旁（或填的位置）的同名新格式
fn plan(source: &str, priority: &[String], filled_dir: &str) -> Option<(Vec<String>, PathBuf)> {
    let extension = target_extension(source)?;
    let product = named_output(
        source,
        filled_dir,
        &format!("{}{extension}", stem_of(source)),
    );
    let mut arguments: Vec<String> = vec![
        "office".to_owned(),
        "convert".to_owned(),
        source.to_owned(),
        product.to_string_lossy().into_owned(),
    ];
    if let Some(list) = priority_argument(priority) {
        arguments.extend(["--engine-priority".to_owned(), list]);
    }
    Some((arguments, product))
}

/// Office 转换页的状态
#[derive(Clone, Copy)]
pub struct OfficeState {
    pub source: super::Source,
    pub location: LocationField,
    /// `office detect` 读出来的引擎；还没探测是空的
    pub engines: Signal<Vec<Engine>>,
    /// 勾了的引擎，按勾选先后
    pub priority: Signal<Vec<String>>,
    pub detecting: Signal<bool>,
    /// 探测没成的原因（引擎没找到、命令失败）；空 = 没事
    pub failure: Signal<String>,
}

impl OfficeState {
    /// 没选文件；还没探测；缺省勾内置引擎
    pub fn new() -> Self {
        OfficeState {
            source: super::Source::new(),
            location: LocationField::new(),
            engines: signal(Vec::new()),
            priority: signal(vec![BUILTIN.to_owned()]),
            detecting: signal(false),
            failure: signal(String::new()),
        }
    }

    /// 此刻生效的勾选清单：勾了的里面管得了源文件这一族的（读了跟着变）
    pub fn effective(&self) -> Memo<Vec<String>> {
        let state = *self;
        computed(move || {
            retained(
                &state.priority.with(Vec::clone),
                &state.engines.with(Vec::clone),
                family_of(&state.source.get()),
            )
        })
    }

    /// 勾 / 取消一个引擎
    pub fn toggle(&self, name: &str) {
        self.priority
            .update(|priority| *priority = toggled(priority, name));
    }

    /// 还没探测过就探一次（页面搭起来时调；上一次没成的，下次进页面再试）
    pub fn ensure_detected(&self) {
        if self.engines.with(Vec::is_empty) && !self.detecting.with(|running| *running) {
            self.detect();
        }
    }

    /// 请引擎探测本机装了什么。结果不跟页面走——探测途中换了页，回来照样有
    pub fn detect(&self) {
        if self.detecting.with(|running| *running) {
            return;
        }
        self.detecting.set(true);
        self.failure.set(String::new());
        let state = *self;
        tasks::run_brief(
            vec!["office".to_owned(), "detect".to_owned()],
            None,
            move |outcome| {
                state.detecting.set(false);
                match engines_of(outcome.as_ref().map_err(String::as_str)) {
                    Ok(engines) => state.engines.set(engines),
                    Err(reason) => state.failure.set(reason),
                }
            },
        );
    }

    /// 回到空态（引擎清单与勾选保留）
    pub fn clear(&self) {
        self.source.clear();
        self.location.clear();
    }

    /// 源文件认得出、而且至少勾了一个管用的引擎
    pub fn ready(&self) -> bool {
        !self.source.get().is_empty()
            && target_extension(&self.source.get()).is_some()
            && !self.effective().with(Vec::is_empty)
    }

    /// 派给处理台
    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            file_name(&self.source.get()).to_owned(),
            RUN_VERB,
            arguments,
            &product,
            settings,
        );
    }

    /// 给引擎的参数与产物（没选文件、或扩展名认不出时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        plan(
            &self.source.get(),
            &self.effective().with(Vec::clone),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// Office 转换页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<OfficeState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    state.ensure_detected();
    let pick_output = {
        let field = state.location;
        move || toolkit::pick_folder(super::OUTPUT_PICK_LABEL, move |dir| field.assign(dir))
    };
    parts::scroll_page(
        view()
            .child(super::lead_row(NOUN, state.source, move || {
                pick_document(state)
            }))
            .child(
                toolkit::params()
                    .child(super::source_row(
                        state.source,
                        ContentKind::Office,
                        PICK_TITLE,
                        move || pick_document(state),
                    ))
                    .child(parts::setting_row(
                        "目标格式",
                        "同族换成新格式",
                        text(move || target_label(&state.source.get()))
                            .text_size(crate::ui::scale::st(parts::BODY_SIZE)),
                    )),
            )
            .child(engines_card(state))
            .child(toolkit::params().child(super::output_row_in(
                state.location,
                computed(move || parent_dir(&state.source.get())),
                pick_output,
            )))
            .child(super::action_row(
                None,
                RUN_LABEL,
                move || state.ready(),
                move || state.clear(),
                move || state.run(settings),
            )),
    )
}

/// 弹选择框挑一个文档，选中的填进「输入文件」
fn pick_document(state: OfficeState) {
    toolkit::pick_file(PICK_TITLE, move |path| {
        state.source.set(path, ContentKind::Office);
    });
}

/// 「装了什么」卡：标题 + 重新检测；每个引擎一行（勾选框、名字、行尾的使用顺序），下面是它装了
/// 哪几份、在哪、什么版本、用不了的原因
fn engines_card(state: OfficeState) -> impl IntoElement {
    parts::card()
        .mt(crate::ui::scale::sp(CARD_TOP))
        .px(crate::ui::scale::sp(CARD_PAD_X))
        .py(crate::ui::scale::sp(CARD_PAD_Y))
        .gap(crate::ui::scale::sp(CARD_GAP))
        .child(card_head(state))
        .child(card_body(state))
        // 探测没成、或还没回来时没有提示：正文已经说了
        .child(when(
            move || state.failure.with(String::is_empty) && !state.engines.with(Vec::is_empty),
            move || card_hint(state),
        ))
}

/// 卡的头行：标题，行尾是「检测中…」或「重新检测」
fn card_head(state: OfficeState) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(crate::ui::scale::sp(ROW_INLINE_GAP))
        .child(text(ENGINES_TITLE).text_size(crate::ui::scale::st(parts::BODY_SIZE)))
        .child(dynamic(move || {
            view()
                .flex_1()
                .justify_end()
                .child(if state.detecting.get() {
                    muted_line(DETECTING_TEXT).into_element()
                } else {
                    toolkit::small_button(REDETECT_LABEL, move || state.detect()).into_element()
                })
        }))
}

/// 卡的正文：探测没成是原因；还没回来是「正在看…」；回来了是每个引擎一行
fn card_body(state: OfficeState) -> AnyElement {
    dynamic(move || {
        let failure = state.failure.with(String::clone);
        if !failure.is_empty() {
            return toolkit::error_row(move || failure.clone(), 0.0).into_element();
        }
        let engines = state.engines.with(Vec::clone);
        if engines.is_empty() {
            return muted_line(WAITING_TEXT).into_element();
        }
        let rows: Vec<AnyElement> = engines
            .iter()
            .cloned()
            .map(|engine| engine_row(state, engine))
            .collect();
        view()
            .flex_col()
            .gap(crate::ui::scale::sp(CARD_GAP))
            .children(rows)
            .into_element()
    })
    .into_element()
}

/// 一个引擎一行：勾选框（名字就是标签）+ 行尾的使用顺序；下面的小字是它装了什么
fn engine_row(state: OfficeState, engine: Engine) -> AnyElement {
    let name = engine.name.clone();
    let toggle_name = name.clone();
    let rank_name = name.clone();
    let priority = state.priority;
    let engines = state.engines;
    let source = state.source;
    let shown = engine.clone();
    view()
        .flex_col()
        .gap(crate::ui::scale::sp(DETAIL_TOP))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(crate::ui::scale::sp(ROW_INLINE_GAP))
                .child(
                    checkbox()
                        // 可点的东西手型（组件库缺省是箭头）
                        .cursor(Cursor::Pointer)
                        .checked(move || {
                            is_checked(
                                &priority.with(Vec::clone),
                                &engines.with(Vec::clone),
                                &source.get(),
                                &name,
                            )
                        })
                        .on_change(move |_: &bool| state.toggle(&toggle_name))
                        .disabled(move || !serves(&shown, family_of(&state.source.get())))
                        .child(text(engine.label.clone())),
                )
                // 行尾的数字：在这份清单里排第几个用
                .child(dynamic(move || {
                    let rank = rank_of(
                        &retained(
                            &priority.with(Vec::clone),
                            &engines.with(Vec::clone),
                            family_of(&source.get()),
                        ),
                        &rank_name,
                    );
                    view()
                        .flex_1()
                        .justify_end()
                        .children(
                            rank.map(|rank| toolkit::algo_badge(&rank.to_string()).into_element()),
                        )
                        .into_element()
                })),
        )
        .child(
            view()
                .pl(crate::ui::scale::sp(DETAIL_LEFT))
                .gap(crate::ui::scale::sp(DETAIL_GAP))
                .children(detail_lines(&engine)),
        )
        .into_element()
}

/// 勾选框此刻勾没勾：勾了的里面管得了源文件这一族的才算
fn is_checked(priority: &[String], engines: &[Engine], source: &str, name: &str) -> bool {
    retained(priority, engines, family_of(source))
        .iter()
        .any(|picked| picked == name)
}

/// 引擎下面的小字：每份安装的名字与版本、管哪一族、落在哪；用不了的原因（红叉）；这个引擎
/// 缺哪一族
fn detail_lines(engine: &Engine) -> Vec<AnyElement> {
    let engine_note = short_note(&engine.note);
    let mut lines: Vec<AnyElement> = Vec::new();
    let mut paths: Vec<&str> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for install in &engine.installs {
        let mut named = String::new();
        if install.label != engine.label {
            named.push_str(&install.label);
        }
        if !install.version.is_empty() {
            if !named.is_empty() {
                named.push_str(" · ");
            } else {
                named.push_str("版本 ");
            }
            named.push_str(&install.version);
        }
        if !named.is_empty() || install.family.is_some() {
            let family = install.family.as_deref().map(|family| {
                let caption = format!("只管 {}", family.to_uppercase());
                toolkit::pill(&caption, colors::surface_hover(), colors::text_muted())
                    .into_element()
            });
            lines.push(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(crate::ui::scale::sp(DETAIL_INLINE_GAP))
                    .children((!named.is_empty()).then(|| muted_line(&named)))
                    .children(family)
                    .into_element(),
            );
        }
        if !install.path.is_empty() && !paths.contains(&install.path.as_str()) {
            paths.push(&install.path);
        }
        if !install.usable && install.note != engine.note {
            let note = short_note(&install.note);
            if !note.is_empty() && !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    let shown_paths: Vec<String> = paths.into_iter().map(str::to_owned).collect();
    for path in shown_paths {
        lines.push(mono_line(path).into_element());
    }
    for note in notes {
        lines.push(note_line(note).into_element());
    }
    if !engine_note.is_empty() {
        lines.push(muted_line(&engine_note).into_element());
    }
    lines
}

/// 一行灰字
fn muted_line(sentence: &str) -> impl IntoElement {
    let sentence = sentence.to_owned();
    text(move || sentence.clone())
        .text_size(crate::ui::scale::st(SIZE_LABEL_SIZE))
        .text_color(colors::text_muted())
}

/// 一行等宽的灰字（安装落点：完整显示，放不下就换行）
fn mono_line(sentence: String) -> impl IntoElement {
    text(sentence)
        .font_family(crate::assets::MONO)
        .text_size(crate::ui::scale::st(SIZE_LABEL_SIZE))
        .text_color(colors::text_muted())
}

/// 用不了的原因：红圆叉 + 主句
fn note_line(note: String) -> impl IntoElement {
    view()
        .flex_row()
        .items_start()
        .gap(crate::ui::scale::sp(DETAIL_INLINE_GAP))
        .pt(crate::ui::scale::sp(NOTE_ART_TOP))
        .child(Art::Error.view(NOTE_ART_SIZE))
        .child(muted_line(&note))
}

/// 卡下的提示：一个都没勾时点名；勾了就说清顺序与回退
fn card_hint(state: OfficeState) -> impl IntoElement {
    dynamic(move || {
        muted_line(if state.effective().with(Vec::is_empty) {
            NOTHING_CHECKED
        } else {
            ENGINES_HINT
        })
        .into_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 开发机上 `office detect` 的真实输出（路径换成了占位的）：装了内置、PowerPoint、WPS（mac 上
    /// 用不了）、LibreOffice；Word 与 Excel 没装
    const DETECTED: &str = r#"{"engines":[{"engine":"builtin","label":"内置引擎","installs":[{"label":"内置引擎","version":"0.1.17","usable":true}]},{"engine":"msoffice","label":"Microsoft Office","installs":[{"label":"Microsoft PowerPoint","version":"16.115.3","path":"/Apps/Microsoft PowerPoint.app","family":"ppt","usable":true}],"note":"未检测到 Microsoft Word——安装后重试，或设置变量显式指定；未检测到 Microsoft Excel——安装后重试，或设置变量显式指定"},{"engine":"wps","label":"WPS","installs":[{"label":"WPS 文字","version":"12.1.29182","path":"/Apps/wpsoffice.app","family":"doc","usable":false,"note":"检测到 WPS（macOS）但该平台暂无自动化接口——请在 WPS 中另存"},{"label":"WPS 表格","version":"12.1.29182","path":"/Apps/wpsoffice.app","family":"xls","usable":false,"note":"检测到 WPS（macOS）但该平台暂无自动化接口——请在 WPS 中另存"}],"note":"检测到 WPS（macOS）但该平台暂无自动化接口——请在 WPS 中另存"},{"engine":"libreoffice","label":"LibreOffice","installs":[{"label":"LibreOffice","version":"26.2.3.2","path":"/Apps/LibreOffice.app/Contents/MacOS/soffice","usable":true}]}]}"#;

    /// 一条成功的结果，data 里是 `json`
    fn reply(json: &str) -> Reply {
        Reply {
            exit_code: 0,
            data: Some(json.to_owned()),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        }
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 探测结果 → 清单：引擎照给的顺序，每份安装的名字、版本、落点、族、能不能用都在
    #[test]
    fn detect_output_becomes_the_engine_list() {
        let engines = engines_of(Ok(&reply(DETECTED))).expect("读得出");
        assert_eq!(
            engines
                .iter()
                .map(|engine| engine.name.as_str())
                .collect::<Vec<_>>(),
            ["builtin", "msoffice", "wps", "libreoffice"]
        );
        let office = &engines[1];
        assert_eq!(office.label, "Microsoft Office");
        assert_eq!(
            office.installs,
            vec![Install {
                label: "Microsoft PowerPoint".to_owned(),
                version: "16.115.3".to_owned(),
                path: "/Apps/Microsoft PowerPoint.app".to_owned(),
                family: Some("ppt".to_owned()),
                usable: true,
                note: String::new(),
            }]
        );
        assert!(office.note.starts_with("未检测到 Microsoft Word——"));
        // 内置引擎没有落点、三族都管
        assert_eq!(engines[0].installs[0].path, "");
        assert_eq!(engines[0].installs[0].family, None);
        assert!(!engines[2].installs[0].usable);
    }

    /// 探测失败：没跑起来、引擎报错的原因照搬；成功了却读不出清单是失败；一行里没有名字的不算
    #[test]
    fn detect_failures_keep_their_reason() {
        assert_eq!(engines_of(Err("")), Err("命令执行失败".to_owned()));
        assert_eq!(
            engines_of(Err("未找到 zpack 引擎")),
            Err("未找到 zpack 引擎".to_owned())
        );
        let failed = Reply {
            exit_code: 1,
            data: None,
            error_info: Some("别的错".to_owned()),
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };
        assert_eq!(engines_of(Ok(&failed)), Err("别的错".to_owned()));
        assert_eq!(
            engines_of(Ok(&reply("{}"))),
            Err(DETECT_UNREADABLE.to_owned())
        );
        assert_eq!(
            engines_of(Ok(&reply(r#"{"engines":[{"label":"没名字"}]}"#))),
            Err(DETECT_UNREADABLE.to_owned())
        );
    }

    /// 族按扩展名定；目标格式跟着族走；装了 PowerPoint 的引擎转得了 PPT、转不了 DOC；没选源文件时
    /// 有一份能用的就算
    #[test]
    fn the_family_of_the_source_decides_who_can_convert() {
        assert_eq!(family_of("/a/报告.WPS"), Some("doc"), "大小写不计");
        assert_eq!(family_of("/a/b.et"), Some("xls"));
        assert_eq!(family_of("/a/b.dps"), Some("ppt"));
        assert_eq!(family_of("/a/b.docx"), None, "已经是新格式的不转");
        assert_eq!(family_of("no-extension"), None);
        assert_eq!(target_extension("/a/b.doc"), Some(".docx"));
        assert_eq!(target_extension("/a/b.et"), Some(".xlsx"));
        assert_eq!(target_extension("/a/b.ppt"), Some(".pptx"));
        assert_eq!(target_label("/a/报告.wps"), "WPS → DOCX");
        assert_eq!(
            target_label("/a/b.pdf"),
            "认不出这个扩展名——支持 DOC / WPS / XLS / ET / PPT / DPS"
        );

        let engines = engines_of(Ok(&reply(DETECTED))).expect("读得出");
        let office = &engines[1];
        assert!(serves(office, Some("ppt")));
        assert!(!serves(office, Some("doc")), "只装了 PowerPoint");
        assert!(serves(office, None), "没选源文件时有一份能用的就算");
        assert!(!serves(&engines[2], Some("doc")), "WPS 在 mac 上用不了");
        assert!(serves(&engines[3], Some("xls")), "LibreOffice 三族都管");
    }

    /// 勾选：勾着的取消、没勾的排到末尾；生效的清单只留管用的；只剩内置时不带引擎参数
    #[test]
    fn checking_an_engine_queues_it_at_the_end() {
        let engines = engines_of(Ok(&reply(DETECTED))).expect("读得出");
        let mut priority = vec![BUILTIN.to_owned()];
        priority = toggled(&priority, "libreoffice");
        priority = toggled(&priority, "msoffice");
        assert_eq!(priority, names(&["builtin", "libreoffice", "msoffice"]));
        assert_eq!(
            toggled(&priority, "libreoffice"),
            names(&["builtin", "msoffice"]),
            "取消的不动别人的先后"
        );

        // 演示文稿：三份都管用，顺序照勾选先后
        assert_eq!(
            retained(&priority, &engines, Some("ppt")),
            names(&["builtin", "libreoffice", "msoffice"])
        );
        // 文字文档：Microsoft Office 只装了 PowerPoint，不算数
        assert_eq!(
            retained(&priority, &engines, Some("doc")),
            names(&["builtin", "libreoffice"])
        );
        // 重新探测后不在了的引擎不算数
        assert_eq!(
            retained(&priority, &engines[..1], None),
            names(&["builtin"])
        );
        assert_eq!(rank_of(&priority, "msoffice"), Some(3));
        assert_eq!(rank_of(&priority, "wps"), None);

        assert_eq!(priority_argument(&names(&["builtin"])), None);
        assert_eq!(priority_argument(&[]), None);
        // 只勾了别的引擎也要点名——不带参数引擎就用内置的了
        assert_eq!(
            priority_argument(&names(&["libreoffice"])),
            Some("libreoffice".to_owned())
        );
        assert_eq!(
            priority_argument(&names(&["libreoffice", "builtin"])),
            Some("libreoffice,builtin".to_owned())
        );
    }

    /// 参数：`office convert <源> <产物>`，产物是源旁的同名新格式；勾了别的引擎才带
    /// `--engine-priority`；认不出的扩展名派不了
    #[test]
    fn plan_names_the_output_and_the_priority() {
        let (arguments, product) = plan("/tmp/报表.XLS", &names(&["builtin"]), "").unwrap();
        assert_eq!(
            arguments,
            names(&["office", "convert", "/tmp/报表.XLS", "/tmp/报表.xlsx"])
        );
        assert_eq!(product, PathBuf::from("/tmp/报表.xlsx"));

        let (arguments, product) = plan(
            "/tmp/deck.ppt",
            &names(&["libreoffice", "builtin"]),
            "/tmp/out",
        )
        .unwrap();
        assert_eq!(arguments.last().unwrap(), "libreoffice,builtin");
        assert!(arguments.contains(&"--engine-priority".to_owned()));
        assert_eq!(product, PathBuf::from("/tmp/out/deck.pptx"));

        assert_eq!(plan("/tmp/a.pdf", &names(&["builtin"]), ""), None);
    }

    /// 说明只留主句
    #[test]
    fn notes_keep_their_headline() {
        assert_eq!(
            short_note("未检测到 Microsoft Word——安装后重试；未检测到 Microsoft Excel——安装后重试"),
            "未检测到 Microsoft Word；未检测到 Microsoft Excel"
        );
        assert_eq!(short_note(""), "");
        assert_eq!(short_note("——只有补救"), "");
    }
}
