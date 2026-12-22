//! PDF 的四页：合并（清单顺序即合并顺序）、提取页、旋转（只改元数据）、统一页面尺寸。
//!
//! 都派给处理台；产物落在源文件旁（或填的输出位置），同名不覆盖——已存在自动加序号。

use std::path::PathBuf;
use std::rc::Rc;

use nsh_core::prelude::*;
use nsh_longbridge::input;

use super::{
    SinglePage, file_row, keep_kind, launch, named_output, output_path, reorder, single_page,
    switch_row,
};
use crate::compress::plan;
use crate::format::human_size;
use crate::paths::file_name;
use crate::settings::SettingsStore;
use crate::sizing::Sizer;
use crate::sniff::ContentKind;
use crate::ui::fields::LocationField;
use crate::ui::parts;
use crate::ui::reorder_list::reorder_list;
use crate::ui::toolkit;
use crate::validate::{validate_page_dimension, validate_pages_spec};

/// 引导句里的叫法
const NOUN: &str = "PDF";

/// 四页的选择框标题
const MERGE_PICK_TITLE: &str = "选择要合并的 PDF";
const PICK_TITLE: &str = "选择 PDF";

/// 主按钮上的字
const MERGE_LABEL: &str = "合并 PDF";
const EXTRACT_LABEL: &str = "提取页面";
const ROTATE_LABEL: &str = "旋转";
const RESIZE_LABEL: &str = "统一尺寸";

/// 旋转页主按钮的无障碍名（侧栏的页名是「PDF 旋转」，任务卡上也写着「旋转」）
const ROTATE_NAME: &str = "旋转页面";

/// 合并任务在任务卡上的标题
const MERGE_TITLE: &str = "PDF 合并";

/// 任务卡上的动作名
const MERGE_VERB: &str = "合并";
const EXTRACT_VERB: &str = "提取页";
const ROTATE_VERB: &str = "旋转";
const RESIZE_VERB: &str = "统一尺寸";

/// 产物后缀
const EXTRACT_SUFFIX: &str = "-extract.pdf";
const ROTATE_SUFFIX: &str = "-rotated.pdf";
const RESIZE_SUFFIX: &str = "-resized.pdf";

/// 合并产物的缺省名字，与名字输入框的占位话
const MERGE_DEFAULT_NAME: &str = "合并文档";
const MERGE_NAME_PLACEHOLDER: &str = "合并文档（默认）";

/// 页码区间的占位话：必填的（提取页）与可留空的（旋转 / 统一尺寸）
const PAGES_PLACEHOLDER: &str = "1-3,5,8-";
const OPTIONAL_PAGES_PLACEHOLDER: &str = "1-3,5,8-（可选）";

/// 旋转方向：值是引擎的子命令，后面是下拉里显示的话
const DIRECTIONS: [(&str, &str); 3] = [
    ("rotate-left", "左转 90°"),
    ("rotate-right", "右转 90°"),
    ("rotate-180", "转 180°"),
];

/// 统一页面尺寸的纸型：值给引擎（可带 L 尾缀定方向），后面是下拉里显示的话
const SIZE_OPTIONS: [(&str, &str); 8] = [
    ("a4", "A4"),
    ("a4l", "A4 横向"),
    ("a3", "A3"),
    ("a3l", "A3 横向"),
    ("a5", "A5"),
    ("letter", "Letter"),
    ("letterl", "Letter 横向"),
    ("legal", "Legal"),
];

/// 下拉里「自定义」那一项的下标（跟在纸型后面）
const CUSTOM_SIZE_INDEX: usize = SIZE_OPTIONS.len();

/// 下拉里「自定义」显示的话
const CUSTOM_SIZE_LABEL: &str = "自定义…";

/// 自定义尺寸两个输入框的占位话
const WIDTH_PLACEHOLDER: &str = "210";
const HEIGHT_PLACEHOLDER: &str = "297";

/// 下拉的最小宽
const DIRECTION_WIDTH: f32 = 130.0;
const SIZE_WIDTH: f32 = 130.0;

/// 自定义尺寸输入框的宽
const DIMENSION_WIDTH: f32 = 84.0;

/// 清单卡的上距
const LIST_TOP: f32 = 12.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "PDF 页的状态由根组件交下来";
const NO_SETTINGS: &str = "壳的设置由根组件交下来";

// ── 合并 ──

/// PDF 合并页的状态
#[derive(Clone, Copy)]
pub struct PdfMergeState {
    /// 待合并的 PDF；清单顺序即合并顺序
    pub inputs: Signal<Vec<String>>,
    pub sizes: Sizer,
    /// 合并产物的名字；空 = 「合并文档」
    pub name: Signal<String>,
    pub location: LocationField,
}

impl PdfMergeState {
    /// 空清单
    pub fn new() -> Self {
        PdfMergeState {
            inputs: signal(Vec::new()),
            sizes: Sizer::new(),
            name: signal(String::new()),
            location: LocationField::new(),
        }
    }

    /// 并入清单：内容判格——认出不是 PDF 的跳过并说一声，认不出的放行交给引擎；去重保序
    pub fn add(&self, paths: Vec<PathBuf>) {
        let fresh = keep_kind(paths, ContentKind::Pdf, NOUN, &self.inputs);
        if fresh.is_empty() {
            return;
        }
        self.sizes.measure(&fresh);
        self.inputs.update(|inputs| inputs.extend(fresh));
    }

    /// 从清单里移出一项
    pub fn remove(&self, path: &str) {
        self.inputs
            .update(|inputs| inputs.retain(|input| input != path));
        self.sizes.forget(&self.inputs.with_untracked(Vec::clone));
    }

    /// 清单里把一项挪到另一个位置
    pub fn reorder(&self, from: usize, to: usize) {
        reorder(&self.inputs, from, to);
    }

    /// 清空，回到空态
    pub fn clear(&self) {
        self.inputs.set(Vec::new());
        self.sizes.forget(&[]);
        self.name.set(String::new());
        self.location.clear();
    }

    /// 两个及以上才合得了
    pub fn ready(&self) -> bool {
        self.inputs.with(|inputs| inputs.len() >= 2)
    }

    /// 派给处理台
    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            MERGE_TITLE.to_owned(),
            MERGE_VERB,
            arguments,
            &product,
            settings,
        );
    }

    /// 给引擎的参数与产物（清单不够两项时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        merge_plan(
            &self.inputs.with_untracked(Vec::clone),
            &self.name.with_untracked(String::clone),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 给引擎的参数与产物：`pdf merge <PDF…> <输出>`，顺序照清单；输出是首文件旁（或填的位置）
/// 的 `<名字>.pdf`
fn merge_plan(inputs: &[String], name: &str, filled_dir: &str) -> Option<(Vec<String>, PathBuf)> {
    let first = inputs.first()?;
    let product = named_output(first, filled_dir, &format!("{}.pdf", merge_stem(name)));
    let mut arguments: Vec<String> = vec!["pdf".to_owned(), "merge".to_owned()];
    arguments.extend(inputs.iter().cloned());
    arguments.push(product.to_string_lossy().into_owned());
    Some((arguments, product))
}

/// 产物的名字：空 = 合并文档；自己带了 `.pdf` 的不重复接
fn merge_stem(name: &str) -> String {
    let name = name.trim();
    let name = if name.to_lowercase().ends_with(".pdf") {
        &name[..name.len() - 4]
    } else {
        name
    };
    if name.is_empty() {
        MERGE_DEFAULT_NAME.to_owned()
    } else {
        name.to_owned()
    }
}

/// PDF 合并页
pub(crate) fn merge_page() -> impl IntoElement {
    let state = use_context::<PdfMergeState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    // 引导句：几项、共多大；清单顺序即合并顺序
    let sentence = computed(move || {
        let inputs = state.inputs.with(Vec::clone);
        format!(
            "已准备的{NOUN} {} 项共 {}，可拖拽加入，按清单顺序合并",
            inputs.len(),
            human_size(state.sizes.total(&inputs))
        )
    });
    let count = computed(move || state.inputs.with(Vec::len));
    parts::scroll_page(
        view()
            .child(parts::lead_row(
                move || sentence.get(),
                parts::browse_button(super::BROWSE_LABEL, move || {
                    toolkit::pick_files(MERGE_PICK_TITLE, move |paths| state.add(paths))
                }),
            ))
            .child(list_card(state, count))
            .child(
                toolkit::params()
                    // 输出位置：缺省首文件旁
                    .child(parts::setting_row(
                        super::OUTPUT_LABEL,
                        super::OUTPUT_HINT,
                        super::output_row_in(
                            state.location,
                            computed(move || plan::default_dir(&state.inputs.with(Vec::clone))),
                            pick_output(state.location),
                        ),
                    ))
                    .child(parts::setting_row(
                        "名字",
                        "合并产物文件名",
                        text_input(state.name, "名字", MERGE_NAME_PLACEHOLDER),
                    )),
            )
            .child(super::action_row(
                None,
                MERGE_LABEL,
                move || state.ready(),
                move || state.clear(),
                move || state.run(settings),
            )),
    )
}

/// 清单卡：可拖拽排序（合并顺序跟着走）
fn list_card(state: PdfMergeState, count: Memo<usize>) -> impl IntoElement {
    parts::card()
        .mt(crate::ui::scale::sp(LIST_TOP))
        .overflow_hidden()
        .child(reorder_list(
            state.inputs,
            |path: &String| path.clone(),
            move |from, to| state.reorder(from, to),
            move |path, index| {
                file_row(state.sizes, path, index, count, {
                    move |path| state.remove(path)
                })
            },
        ))
}

/// 「输出位置」的「选择」钮：弹选择框挑目录
fn pick_output(field: LocationField) -> impl Fn() + 'static {
    move || toolkit::pick_folder(super::OUTPUT_PICK_LABEL, move |dir| field.assign(dir))
}

/// 单行的文字输入框：白了底、描边、32 高，手型
fn text_input(
    value: Signal<String>,
    label: &'static str,
    placeholder: &'static str,
) -> impl IntoElement {
    input()
        .value(move || Some(value.get().into()))
        .on_change(move |text: &String| value.set(text.clone()))
        .placeholder(placeholder)
        .accessibility_label(label)
}

// ── 提取页 ──

/// PDF 提取页的状态
#[derive(Clone, Copy)]
pub struct PdfExtractState {
    pub source: super::Source,
    /// 页码区间（必填）
    pub pages: Signal<String>,
    pub location: LocationField,
}

impl PdfExtractState {
    pub fn new() -> Self {
        PdfExtractState {
            source: super::Source::new(),
            pages: signal(String::new()),
            location: LocationField::new(),
        }
    }

    /// 页码区间填得对不对（空串 = 没问题；空着不算错，只是主按钮点不动）
    pub fn pages_issue(&self) -> Memo<String> {
        let pages = self.pages;
        computed(move || validate_pages_spec(&pages.with(String::clone), true))
    }

    /// 选定 / 拖入一个 PDF
    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::Pdf);
    }

    /// 回到空态
    pub fn clear(&self) {
        self.source.clear();
        self.pages.set(String::new());
        self.location.clear();
    }

    pub fn ready(&self) -> bool {
        !self.source.get().is_empty() && self.pages_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            file_name(&self.source.get()).to_owned(),
            EXTRACT_VERB,
            arguments,
            &product,
            settings,
        );
    }

    /// 给引擎的参数与产物（没选文件时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        extract_plan(
            &self.source.get(),
            &self.pages.with_untracked(String::clone),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 给引擎的参数与产物：`pdf extract <源> --pages <区间> --output <产物>`；产物是源旁的 `<基名>-extract.pdf`
fn extract_plan(source: &str, pages: &str, filled_dir: &str) -> Option<(Vec<String>, PathBuf)> {
    if source.is_empty() {
        return None;
    }
    let product = output_path(source, filled_dir, EXTRACT_SUFFIX);
    Some((
        vec![
            "pdf".to_owned(),
            "extract".to_owned(),
            source.to_owned(),
            "--pages".to_owned(),
            pages.trim().to_owned(),
            "--output".to_owned(),
            product.to_string_lossy().into_owned(),
        ],
        product,
    ))
}

/// PDF 提取页
pub(crate) fn extract_page() -> impl IntoElement {
    let state = use_context::<PdfExtractState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    single_page(SinglePage {
        noun: NOUN,
        source: state.source,
        want: ContentKind::Pdf,
        pick_title: PICK_TITLE,
        pick: pdf_picker(move |path| state.set_source(path)),
        take: None,
        hint: None,
        above_source: None,
        rows: vec![
            pages_row(
                state.pages,
                "页码区间",
                "如 1-3,5 或 8-",
                PAGES_PLACEHOLDER,
                state.pages_issue(),
            )
            .into_element(),
        ],
        location: state.location,
        run_label: EXTRACT_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

/// 「选择」钮：弹选择框挑一个 PDF，选中的交给 `take`
fn pdf_picker(take: impl Fn(String) + Clone + 'static) -> Rc<dyn Fn()> {
    Rc::new(move || toolkit::pick_file(PICK_TITLE, take.clone()))
}

/// 「页码区间」这一行：控件 + 其下的校验红字（填了才判）
fn pages_row(
    pages: Signal<String>,
    label: &'static str,
    hint: &'static str,
    placeholder: &'static str,
    issue: Memo<String>,
) -> impl IntoElement {
    parts::setting_row(
        label,
        hint,
        parts::setting_control(
            Some(issue),
            input()
                .value(move || Some(pages.get().into()))
                .on_change(move |text: &String| pages.set(text.clone()))
                .placeholder(placeholder)
                .accessibility_label(label),
        ),
    )
}

// ── 旋转 ──

/// PDF 旋转页的状态
#[derive(Clone, Copy)]
pub struct PdfRotateState {
    pub source: super::Source,
    /// 方向：[`DIRECTIONS`] 的下标
    pub direction: Signal<usize>,
    /// 页码区间；空 = 全部页
    pub pages: Signal<String>,
    pub location: LocationField,
}

impl PdfRotateState {
    /// 缺省左转 90°、全部页
    pub fn new() -> Self {
        PdfRotateState {
            source: super::Source::new(),
            direction: signal(0),
            pages: signal(String::new()),
            location: LocationField::new(),
        }
    }

    pub fn pages_issue(&self) -> Memo<String> {
        let pages = self.pages;
        computed(move || validate_pages_spec(&pages.with(String::clone), false))
    }

    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::Pdf);
    }

    /// 回到空态（方向保留）
    pub fn clear(&self) {
        self.source.clear();
        self.pages.set(String::new());
        self.location.clear();
    }

    pub fn ready(&self) -> bool {
        !self.source.get().is_empty() && self.pages_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            file_name(&self.source.get()).to_owned(),
            ROTATE_VERB,
            arguments,
            &product,
            settings,
        );
    }

    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        rotate_plan(
            &self.source.get(),
            self.direction.with_untracked(|index| *index),
            &self.pages.with_untracked(String::clone),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 给引擎的参数与产物：`pdf <方向子命令> <源> --output <产物>`，页码填了才带 `--pages`；
/// 产物是源旁的 `<基名>-rotated.pdf`
fn rotate_plan(
    source: &str,
    direction: usize,
    pages: &str,
    filled_dir: &str,
) -> Option<(Vec<String>, PathBuf)> {
    if source.is_empty() {
        return None;
    }
    let product = output_path(source, filled_dir, ROTATE_SUFFIX);
    Some((
        with_pages(
            vec![
                "pdf".to_owned(),
                direction_command(direction).to_owned(),
                source.to_owned(),
            ],
            &product.to_string_lossy(),
            pages,
        ),
        product,
    ))
}

/// 方向 → 引擎的子命令
fn direction_command(direction: usize) -> &'static str {
    DIRECTIONS[direction.min(DIRECTIONS.len() - 1)].0
}

/// `--output <产物>`，页码区间填了才带 `--pages`
fn with_pages(mut arguments: Vec<String>, product: &str, pages: &str) -> Vec<String> {
    arguments.extend(["--output".to_owned(), product.to_owned()]);
    let pages = pages.trim();
    if !pages.is_empty() {
        arguments.extend(["--pages".to_owned(), pages.to_owned()]);
    }
    arguments
}

/// PDF 旋转页
pub(crate) fn rotate_page() -> impl IntoElement {
    let state = use_context::<PdfRotateState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    let current = state.direction;
    single_page(SinglePage {
        noun: NOUN,
        source: state.source,
        want: ContentKind::Pdf,
        pick_title: PICK_TITLE,
        pick: pdf_picker(move |path| state.set_source(path)),
        take: None,
        hint: None,
        above_source: None,
        rows: vec![
            parts::setting_row(
                "方向",
                "仅改元数据",
                toolkit::dropdown(
                    "方向",
                    &DIRECTIONS,
                    DIRECTION_WIDTH,
                    move || DIRECTIONS[current.get()].0.to_owned(),
                    {
                        move |chosen| {
                            if let Some(index) =
                                DIRECTIONS.iter().position(|(value, _)| *value == chosen)
                            {
                                state.direction.set(index);
                            }
                        }
                    },
                ),
            )
            .into_element(),
            pages_row(
                state.pages,
                "页码",
                "留空=全部页",
                OPTIONAL_PAGES_PLACEHOLDER,
                state.pages_issue(),
            )
            .into_element(),
        ],
        location: state.location,
        run_label: ROTATE_LABEL,
        cta_name: Some(ROTATE_NAME),
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

// ── 页面尺寸 ──

/// PDF 页面尺寸页的状态
#[derive(Clone, Copy)]
pub struct PdfResizeState {
    pub source: super::Source,
    /// 纸型：[`SIZE_OPTIONS`] 的下标，[`CUSTOM_SIZE_INDEX`] = 自定义
    pub size: Signal<usize>,
    /// 自定义尺寸的宽与高（毫米）
    pub width: Signal<String>,
    pub height: Signal<String>,
    /// 页码区间；空 = 全部页
    pub pages: Signal<String>,
    /// 含文字页仍缩放（引擎缺省拒绝含文字页的 PDF）
    pub force: Signal<bool>,
    pub location: LocationField,
}

impl PdfResizeState {
    /// 缺省 A4、全部页
    pub fn new() -> Self {
        PdfResizeState {
            source: super::Source::new(),
            size: signal(0),
            width: signal(String::new()),
            height: signal(String::new()),
            pages: signal(String::new()),
            force: signal(false),
            location: LocationField::new(),
        }
    }

    pub fn pages_issue(&self) -> Memo<String> {
        let pages = self.pages;
        computed(move || validate_pages_spec(&pages.with(String::clone), false))
    }

    /// 自定义尺寸填得对不对（空串 = 没问题；没选自定义时恒没问题）
    pub fn custom_issue(&self) -> Memo<String> {
        let state = *self;
        computed(move || {
            if state.size.get() != CUSTOM_SIZE_INDEX {
                return String::new();
            }
            let width = state.width.with(String::clone);
            let height = state.height.with(String::clone);
            for (text, side) in [(&width, "宽"), (&height, "高")] {
                let issue = validate_page_dimension(text, side);
                if !issue.is_empty() {
                    return issue;
                }
            }
            String::new()
        })
    }

    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::Pdf);
    }

    /// 回到空态（纸型保留）
    pub fn clear(&self) {
        self.source.clear();
        self.width.set(String::new());
        self.height.set(String::new());
        self.pages.set(String::new());
        self.force.set(false);
        self.location.clear();
    }

    pub fn ready(&self) -> bool {
        !self.source.get().is_empty()
            && self.pages_issue().with(String::is_empty)
            && self.custom_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            file_name(&self.source.get()).to_owned(),
            RESIZE_VERB,
            arguments,
            &product,
            settings,
        );
    }

    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        resize_plan(
            &self.source.get(),
            &size_spec(
                self.size.with_untracked(|index| *index),
                &self.width.with_untracked(String::clone),
                &self.height.with_untracked(String::clone),
            ),
            &self.pages.with_untracked(String::clone),
            self.force.with_untracked(|force| *force),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 给引擎的 `--size`：纸型原样；自定义是 `宽x高mm`
fn size_spec(size: usize, width: &str, height: &str) -> String {
    if size == CUSTOM_SIZE_INDEX {
        format!("{}x{}mm", width.trim(), height.trim())
    } else {
        SIZE_OPTIONS[size.min(SIZE_OPTIONS.len() - 1)].0.to_owned()
    }
}

/// 给引擎的参数与产物：`pdf resize <源> --size <尺寸> --output <产物>`，页码填了才带 `--pages`，
/// 勾了才带 `--force`；产物是源旁的 `<基名>-resized.pdf`
fn resize_plan(
    source: &str,
    size_spec: &str,
    pages: &str,
    force: bool,
    filled_dir: &str,
) -> Option<(Vec<String>, PathBuf)> {
    if source.is_empty() {
        return None;
    }
    let product = output_path(source, filled_dir, RESIZE_SUFFIX);
    let mut arguments = with_pages(
        vec![
            "pdf".to_owned(),
            "resize".to_owned(),
            source.to_owned(),
            "--size".to_owned(),
            size_spec.to_owned(),
        ],
        &product.to_string_lossy(),
        pages,
    );
    if force {
        arguments.push("--force".to_owned());
    }
    Some((arguments, product))
}

/// PDF 页面尺寸页
pub(crate) fn resize_page() -> impl IntoElement {
    let state = use_context::<PdfResizeState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    let size = state.size;
    single_page(SinglePage {
        noun: NOUN,
        source: state.source,
        want: ContentKind::Pdf,
        pick_title: PICK_TITLE,
        pick: pdf_picker(move |path| state.set_source(path)),
        take: None,
        hint: None,
        above_source: None,
        rows: vec![
            parts::setting_row(
                "纸型",
                "统一页面尺寸",
                toolkit::dropdown(
                    "纸型",
                    &SIZE_OPTIONS_WITH_CUSTOM,
                    SIZE_WIDTH,
                    move || size_option_value(size.get()).to_owned(),
                    {
                        move |chosen| {
                            if let Some(index) = SIZE_OPTIONS_WITH_CUSTOM
                                .iter()
                                .position(|(value, _)| *value == chosen)
                            {
                                state.size.set(index);
                            }
                        }
                    },
                ),
            )
            .into_element(),
            when(
                move || state.size.with(|index| *index == CUSTOM_SIZE_INDEX),
                move || custom_size_row(state, state.custom_issue()),
            )
            .into_element(),
            pages_row(
                state.pages,
                "页码",
                "留空=全部页",
                OPTIONAL_PAGES_PLACEHOLDER,
                state.pages_issue(),
            )
            .into_element(),
            // 引擎缺省拒绝含文字页的 PDF（缩放会让文字重排）；这里给出那个出口
            switch_row("文字页", "含文字页仍缩放", "含文字页仍缩放", state.force).into_element(),
        ],
        location: state.location,
        run_label: RESIZE_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

/// 下拉里的全部选项：纸型 + 自定义
const SIZE_OPTIONS_WITH_CUSTOM: [(&str, &str); SIZE_OPTIONS.len() + 1] = {
    let mut options: [(&str, &str); SIZE_OPTIONS.len() + 1] = [("", ""); SIZE_OPTIONS.len() + 1];
    let mut option_idx = 0;
    while option_idx < SIZE_OPTIONS.len() {
        options[option_idx] = SIZE_OPTIONS[option_idx];
        option_idx += 1;
    }
    options[SIZE_OPTIONS.len()] = (CUSTOM_SIZE_VALUE, CUSTOM_SIZE_LABEL);
    options
};

/// 「自定义」在下拉里的值
const CUSTOM_SIZE_VALUE: &str = "custom";

/// 下拉此刻选中的值
fn size_option_value(size: usize) -> &'static str {
    SIZE_OPTIONS_WITH_CUSTOM[size.min(SIZE_OPTIONS.len())].0
}

/// 自定义尺寸：宽 × 高（毫米），填错就地红字
fn custom_size_row(state: PdfResizeState, issue: Memo<String>) -> impl IntoElement {
    parts::setting_row(
        "尺寸",
        "宽 × 高（毫米）",
        parts::setting_control(
            Some(issue),
            view()
                .flex_row()
                .items_center()
                .gap(crate::ui::scale::sp(8.0))
                .child(
                    input()
                        .value(move || Some(state.width.get().into()))
                        .on_change(move |text: &String| state.width.set(text.clone()))
                        .placeholder(WIDTH_PLACEHOLDER)
                        .accessibility_label("宽（毫米）")
                        .app_class(Some(
                            format!("w-[{:.0}px]", crate::ui::scale::f(DIMENSION_WIDTH)).into(),
                        )),
                )
                .child(
                    text("×")
                        .text_size(crate::ui::scale::st(parts::BODY_SIZE))
                        .text_color(crate::ui::colors::text_muted()),
                )
                .child(
                    input()
                        .value(move || Some(state.height.get().into()))
                        .on_change(move |text: &String| state.height.set(text.clone()))
                        .placeholder(HEIGHT_PLACEHOLDER)
                        .accessibility_label("高（毫米）")
                        .app_class(Some(
                            format!("w-[{:.0}px]", crate::ui::scale::f(DIMENSION_WIDTH)).into(),
                        )),
                ),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 合并：顺序照清单，产物是首文件旁的 `<名字>.pdf`；名字空 = 合并文档，带了 .pdf 不重复接
    #[test]
    fn merge_follows_the_list_order() {
        let (arguments, product) =
            merge_plan(&strings(&["/tmp/a.pdf", "/tmp/b.pdf"]), "", "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "pdf",
                "merge",
                "/tmp/a.pdf",
                "/tmp/b.pdf",
                "/tmp/合并文档.pdf"
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/合并文档.pdf"));

        let (arguments, _) =
            merge_plan(&strings(&["/tmp/a.pdf"]), " 报告.PDF ", "/tmp/out").unwrap();
        assert_eq!(arguments.last().unwrap(), "/tmp/out/报告.pdf");

        assert_eq!(merge_plan(&[], "x", ""), None, "没有文件合不了");
        assert_eq!(merge_stem(" .pdf "), MERGE_DEFAULT_NAME);
        assert_eq!(merge_stem("年度 总结.pdf "), "年度 总结");
    }

    /// 提取页：区间原样（去首尾空白）；旋转：方向 → 子命令，页码填了才带
    #[test]
    fn extract_and_rotate_name_their_arguments() {
        let (arguments, product) = extract_plan("/tmp/a.pdf", " 1-3,5 ", "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "pdf",
                "extract",
                "/tmp/a.pdf",
                "--pages",
                "1-3,5",
                "--output",
                "/tmp/a-extract.pdf"
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/a-extract.pdf"));
        assert_eq!(extract_plan("", "1", ""), None);

        let (arguments, product) = rotate_plan("/tmp/a.pdf", 1, "", "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "pdf",
                "rotate-right",
                "/tmp/a.pdf",
                "--output",
                "/tmp/a-rotated.pdf"
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/a-rotated.pdf"));
        let (arguments, _) = rotate_plan("/tmp/a.pdf", 2, " 2-4 ", "/tmp/out").unwrap();
        assert_eq!(arguments.last().unwrap(), "2-4");
        assert!(arguments.contains(&"--pages".to_owned()));
        assert_eq!(rotate_plan("", 0, "", ""), None);
    }

    /// 统一尺寸：纸型原样、自定义拼成 `宽x高mm`；页码填了才带，勾了才带 --force
    #[test]
    fn resize_passes_the_size_and_the_extras() {
        let (arguments, product) = resize_plan("/tmp/a.pdf", "a4l", "", false, "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "pdf",
                "resize",
                "/tmp/a.pdf",
                "--size",
                "a4l",
                "--output",
                "/tmp/a-resized.pdf"
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/a-resized.pdf"));

        let (arguments, _) = resize_plan("/tmp/a.pdf", "200x100mm", "1-2", true, "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "pdf",
                "resize",
                "/tmp/a.pdf",
                "--size",
                "200x100mm",
                "--output",
                "/tmp/a-resized.pdf",
                "--pages",
                "1-2",
                "--force"
            ])
        );
        assert_eq!(resize_plan("", "a4", "", false, ""), None);

        assert_eq!(size_spec(0, "", ""), "a4");
        assert_eq!(size_spec(1, "", ""), "a4l");
        assert_eq!(size_spec(CUSTOM_SIZE_INDEX, " 210 ", "297"), "210x297mm");
    }

    /// 下拉里的纸型引擎都认得（值原样给 `--size`）
    #[test]
    fn every_offered_paper_is_a_plain_paper_name() {
        for (value, label) in SIZE_OPTIONS {
            assert!(value.is_ascii() && !value.is_empty(), "{value}");
            assert!(!label.is_empty());
        }
        assert_eq!(SIZE_OPTIONS_WITH_CUSTOM.len(), CUSTOM_SIZE_INDEX + 1);
        assert_eq!(size_option_value(CUSTOM_SIZE_INDEX), CUSTOM_SIZE_VALUE);
        assert_eq!(direction_command(0), "rotate-left");
        assert_eq!(direction_command(99), "rotate-180", "越界落在最后一项");
    }
}
