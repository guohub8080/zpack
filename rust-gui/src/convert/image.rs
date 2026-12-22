//! 图片的三页：转换（换格式）、压缩（压到目标体积——只压得了 JPG）、新建空白占位图。
//!
//! 图片转换与图片压缩共用一张预览画框（[`Preview`]），贴在输入文件字段上方。压缩只对 JPG 派任务：
//! PNG / WebP / GIF / BMP / TIFF 是无损编码，没有质量维度，引擎会拒；HEIC 这些没有可写的编码器，
//! 引擎也拒——是不是 JPG 按文件内容认，不看扩展名。不派注定失败的任务，用一条提醒横幅说明白。
//! 新建页没有输入文件：尺寸、颜色、打印密度、名字四行，产物缺省落在桌面。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::prelude::*;
use nsh_longbridge::{input, radio_group, radio_group_item};
use serde_json::Value;

use super::{
    Preview, SinglePage, issue_of, keep_kind, launch, launch_summarizing, named_output, output_in,
    pick_one, single_page, stem_of, text_field_row,
};
use crate::compress::plan;
use crate::engine::Reply;
use crate::format::human_size;
use crate::paths::{desktop_dir, file_name, numbered_path};
use crate::settings::SettingsStore;
use crate::sizing::Sizer;
use crate::sniff::{self, ContentKind};
use crate::tasks::TaskInfo;
use crate::ui::colors;
use crate::ui::entry_row::plain_list;
use crate::ui::fields::LocationField;
use crate::ui::parts::{self, SIZE_LABEL_SIZE};
use crate::ui::toolkit::{self, FEEDBACK_TOP};
use crate::validate::{self, visible_issue};

/// 引导句里的叫法
const NOUN: &str = "图片";

/// 「选择」钮与它弹出的选择框的名字
const CONVERT_PICK_TITLE: &str = "选择要转换的图片";
const COMPRESS_PICK_TITLE: &str = "选择要压缩的图片";

/// 主按钮上的字、任务卡上的动作名
const CONVERT_LABEL: &str = "转换";
const CONVERT_VERB: &str = "转换";
const COMPRESS_LABEL: &str = "压缩图片";
const COMPRESS_VERB: &str = "压缩";

/// 引导行行尾的「清空」
const CLEAR_LABEL: &str = "清空";

/// 图片转换能出的格式：值是输出文件的扩展名，后面是下拉里显示的话
const FORMATS: [(&str, &str); 6] = [
    (".png", "PNG"),
    (".jpg", "JPG"),
    (".webp", "WebP"),
    (".bmp", "BMP"),
    (".tiff", "TIFF"),
    (".gif", "GIF"),
];

/// 输出格式下拉的最小宽
const FORMAT_WIDTH: f32 = 110.0;

/// 目标体积的档位：值原样给引擎，后面是下拉里显示的话
const TARGETS: [(&str, &str); 4] = [
    ("100KB", "100KB"),
    ("500KB", "500KB"),
    ("1MB", "1MB"),
    ("5MB", "5MB"),
];

/// 下拉里「自定义」那一项（跟在档位后面）的值、显示的话；自定义体积输入框的占位话与宽
const CUSTOM_TARGET_VALUE: &str = "custom";
const CUSTOM_TARGET_LABEL: &str = "自定义…";
const CUSTOM_PLACEHOLDER: &str = "如 300KB / 2MB";
const CUSTOM_WIDTH: f32 = 120.0;

/// 下拉里「自定义」那一项的下标（跟在档位后面）
const CUSTOM_TARGET_INDEX: usize = TARGETS.len();

/// 目标体积下拉的最小宽、它与自定义输入框之间
const TARGET_WIDTH: f32 = 130.0;
const TARGET_GAP: f32 = 8.0;

/// 压缩策略：值给引擎的 `--priority`，后面是单选里的名字与一句说明（说明照引擎的实际做法写）
const STRATEGIES: [(&str, &str, &str); 4] = [
    (
        "size-first",
        "先缩尺寸",
        "画质钉在 q90（视觉无损档），逐档缩小分辨率；缩到 5% 仍装不下才降画质兜底",
    ),
    (
        "size-only",
        "只缩尺寸",
        "画质钉在 q90 绝不降，只缩小分辨率；缩到 5% 仍装不下就失败",
    ),
    (
        "quality-first",
        "先降画质",
        "分辨率先不动，清晰度逐档下调但不低于 q50；还不够再缩尺寸",
    ),
    (
        "quality-only",
        "只降画质",
        "分辨率绝不缩小，清晰度一路降到 q1；仍装不下就失败",
    ),
];

/// 策略单选排成两列：列间、行间，选中项的说明与单选之间
const STRATEGY_COLUMN_GAP: f32 = 24.0;
const STRATEGY_ROW_GAP: f32 = 8.0;
const STRATEGY_NOTE_TOP: f32 = 6.0;

/// 压缩产物文件名的中缀（接在源基名后面）
const COMPRESSED_INFIX: &str = "-compressed";

/// 源文件的扩展名不是 .jpg / .jpeg 时，压缩产物用这个（引擎写出的是 JPEG 数据）
const JPEG_EXTENSION: &str = ".jpg";

/// 清单卡的上距
const LIST_TOP: f32 = 12.0;

/// 提醒条的话：一张 JPG 都没有
const NONE_IS_JPEG: &str =
    "所选的都不是 JPG——目标体积压缩只压得了 JPG；其余格式请先在「图片转换」转成 .jpg";

/// 新建图片页的引导句；主按钮上的字、任务卡上的标题与动作名
const NEW_LEAD: &str = "生成空白占位图（可指定颜色与打印密度）";
const NEW_LABEL: &str = "生成图片";
const NEW_TITLE: &str = "新建图片";
const NEW_VERB: &str = "生成";

/// 新建图片的名字空着时的文件名
const DEFAULT_NAME: &str = "空白图.png";

/// 新建图片四个输入框的占位话
const SIZE_PLACEHOLDER: &str = "800x600（或 a4 / 55x90mm）";
const COLOR_PLACEHOLDER: &str = "如 red / #FF0000 / #3344FF88";
const PPI_PLACEHOLDER: &str = "缺省 300";
const NAME_PLACEHOLDER: &str = "空白图.png（默认）";

/// 新建图片的「输出位置」左列的提示（没有源文件，缺省是桌面）
const NEW_OUTPUT_HINT: &str = "默认桌面";

/// context 里该有而没有时的提示
const NO_STATE: &str = "图片页的状态由根组件交下来";
const NO_SETTINGS: &str = "壳的设置由根组件交下来";

// ── 转换 ──

/// 图片转换页的状态
#[derive(Clone, Copy)]
pub struct ImageConvertState {
    pub source: super::Source,
    pub preview: Preview,
    /// 输出格式：[`FORMATS`] 的下标
    pub format: Signal<usize>,
    pub location: LocationField,
}

impl ImageConvertState {
    /// 没选文件；缺省出 PNG
    pub fn new() -> Self {
        ImageConvertState {
            source: super::Source::new(),
            preview: Preview::new(),
            format: signal(0),
            location: LocationField::new(),
        }
    }

    /// 选定 / 拖入一张图：字段与预览一起换
    pub fn set_source(&self, path: String) {
        if self.source.set(path.clone(), ContentKind::Image) {
            self.preview.show(path);
        }
    }

    /// 回到空态（输出格式保留）
    pub fn clear(&self) {
        self.source.clear();
        self.preview.clear();
        self.location.clear();
    }

    pub fn ready(&self) -> bool {
        !self.source.get().is_empty()
    }

    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            file_name(&self.source.get()).to_owned(),
            CONVERT_VERB,
            arguments,
            &product,
            settings,
        );
    }

    /// 给引擎的参数与产物（没选文件时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        convert_plan(
            &self.source.get(),
            FORMATS[self.format.with_untracked(|index| *index)].0,
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 给引擎的参数与产物：`image convert <源> <产物>`；产物是源旁（或填的位置）的同名新格式，
/// 同名不覆盖
fn convert_plan(source: &str, extension: &str, filled_dir: &str) -> Option<(Vec<String>, PathBuf)> {
    if source.is_empty() {
        return None;
    }
    let product = named_output(
        source,
        filled_dir,
        &format!("{}{extension}", stem_of(source)),
    );
    Some((
        vec![
            "image".to_owned(),
            "convert".to_owned(),
            source.to_owned(),
            product.to_string_lossy().into_owned(),
        ],
        product,
    ))
}

/// 图片转换页
pub(crate) fn convert_page() -> impl IntoElement {
    let state = use_context::<ImageConvertState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    let format = state.format;
    let take: Rc<dyn Fn(String)> = Rc::new(move |path| state.set_source(path));
    single_page(SinglePage {
        noun: NOUN,
        source: state.source,
        want: ContentKind::Image,
        pick_title: CONVERT_PICK_TITLE,
        pick: pick_one(CONVERT_PICK_TITLE, Rc::clone(&take)),
        take: Some(take),
        hint: Some(state.preview.size_hint()),
        above_source: Some(
            when(
                move || state.preview.path.with(|path| !path.is_empty()),
                move || state.preview.frame(),
            )
            .into_element(),
        ),
        rows: vec![
            parts::setting_row(
                "输出格式",
                "目标图片格式",
                toolkit::dropdown(
                    "输出格式",
                    &FORMATS,
                    FORMAT_WIDTH,
                    move || FORMATS[format.get()].0.to_owned(),
                    {
                        move |chosen| {
                            if let Some(index) =
                                FORMATS.iter().position(|(value, _)| *value == chosen)
                            {
                                state.format.set(index);
                            }
                        }
                    },
                ),
            )
            .into_element(),
        ],
        location: state.location,
        run_label: CONVERT_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

// ── 压缩 ──

/// 一张图的压缩任务：源文件与给引擎的参数、产物
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressJob {
    pub source: String,
    pub arguments: Vec<String>,
    pub product: PathBuf,
}

/// 图片压缩页的状态
#[derive(Clone, Copy)]
pub struct ImageCompressState {
    /// 待压缩的图片；其中不是 JPG 的不派任务，只提醒
    pub inputs: Signal<Vec<String>>,
    pub sizes: Sizer,
    /// 只有一张时的预览
    pub preview: Preview,
    /// [`Self::inputs`] 里是 JPG 的那几张（顺序照清单）；派任务只认它
    pub jpegs: Signal<Vec<String>>,
    /// 目标体积：[`TARGETS`] 的下标，[`CUSTOM_TARGET_INDEX`] = 自定义
    pub target: Signal<usize>,
    /// 自定义的目标体积
    pub custom: Signal<String>,
    /// 压缩策略：[`STRATEGIES`] 的下标
    pub strategy: Signal<usize>,
    pub location: LocationField,
}

impl ImageCompressState {
    /// 空清单；缺省压到 100KB、先缩尺寸（引擎的缺省档）
    pub fn new() -> Self {
        ImageCompressState {
            inputs: signal(Vec::new()),
            sizes: Sizer::new(),
            preview: Preview::new(),
            jpegs: signal(Vec::new()),
            target: signal(0),
            custom: signal(String::new()),
            strategy: signal(0),
            location: LocationField::new(),
        }
    }

    /// 并入清单：内容判格——认出不是图片的跳过并说一声，认不出的放行交给引擎；去重保序
    pub fn add(&self, paths: Vec<PathBuf>) {
        let fresh = keep_kind(paths, ContentKind::Image, NOUN, &self.inputs);
        if fresh.is_empty() {
            return;
        }
        self.sizes.measure(&fresh);
        self.inputs.update(|inputs| inputs.extend(fresh));
        self.sync();
    }

    /// 从清单里移出一项
    pub fn remove(&self, path: &str) {
        self.inputs
            .update(|inputs| inputs.retain(|input| input != path));
        self.sizes.forget(&self.inputs.with_untracked(Vec::clone));
        self.sync();
    }

    /// 清空，回到空态（档位与策略保留）
    pub fn clear(&self) {
        self.inputs.set(Vec::new());
        self.sizes.forget(&[]);
        self.location.clear();
        self.sync();
    }

    /// 清单变了：挑出 JPG；只有一张时画预览，别的时候不画
    fn sync(&self) {
        let inputs = self.inputs.with_untracked(Vec::clone);
        let jpegs: Vec<String> = inputs
            .iter()
            .filter(|path| sniff::is_jpeg(Path::new(path)))
            .cloned()
            .collect();
        self.jpegs.set(jpegs);
        match inputs.first() {
            Some(only) if inputs.len() == 1 => self.preview.show(only.clone()),
            _ => self.preview.clear(),
        }
    }

    /// 给引擎的 `--target-size`：档位原样，自定义是填的那个。读信号要留痕——主按钮的可用态
    /// 靠它重算（用 `with_untracked` 读，选了「自定义」清空输入框按钮也不灰：无头测试抓到的）
    pub fn target_text(&self) -> String {
        let target = self.target.with(|index| *index);
        if target == CUSTOM_TARGET_INDEX {
            self.custom.with(String::clone)
        } else {
            TARGETS[target.min(TARGETS.len() - 1)].0.to_owned()
        }
    }

    /// 自定义体积填得对不对（空串 = 没问题；没选自定义时恒没问题；空着不算错，只是主按钮点不动）
    pub fn target_issue(&self) -> Memo<String> {
        let state = *self;
        computed(move || {
            if state.target.get() != CUSTOM_TARGET_INDEX {
                return String::new();
            }
            let custom = state.custom.with(String::clone);
            visible_issue(&validate::validate_byte_size(&custom, 0), &custom).to_owned()
        })
    }

    /// 至少一张 JPG，目标体积填了而且没填错。选了「自定义」还没填的时候点不动——空着不飘红，
    /// 只禁用（无头测试抓到的：此前照样点得动，点下去一个任务都不派）
    pub fn ready(&self) -> bool {
        !self.jpegs.with(Vec::is_empty)
            && !self.target_text().is_empty()
            && self.target_issue().with(String::is_empty)
    }

    /// 逐张派给处理台（引擎按单文件出产物；批 = 多任务，单张进度各自可见）
    pub fn run(&self, settings: SettingsStore) {
        let jobs = self.plan();
        for job in &jobs {
            launch_summarizing(
                file_name(&job.source).to_owned(),
                COMPRESS_VERB,
                job.arguments.clone(),
                &job.product,
                settings,
                summarize_compressed,
            );
        }
    }

    /// 给引擎的参数与产物（一张 JPG 都没有时是空的）
    pub fn plan(&self) -> Vec<CompressJob> {
        compress_plan(
            &self.jpegs.with_untracked(Vec::clone),
            &self.target_text(),
            STRATEGIES[self.strategy.with_untracked(|index| *index)].0,
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 压缩产物的扩展名：源文件自己就是 .jpg / .jpeg 的照旧（大小写也照旧），其余一律 .jpg
fn product_extension(source: &str) -> String {
    let extension = Path::new(source)
        .extension()
        .map(|extension| extension.to_string_lossy().into_owned())
        .unwrap_or_default();
    if matches!(extension.to_lowercase().as_str(), "jpg" | "jpeg") {
        format!(".{extension}")
    } else {
        JPEG_EXTENSION.to_owned()
    }
}

/// 每张 JPG 一个任务：`image compress <源> --target-size <目标> --priority <策略> --output <产物>`；
/// 产物是源旁（或填的位置）的 `<基名>-compressed<扩展名>`。产物一律点名（不交给引擎就地覆盖）。
/// 同一批里有同名基名、又都落在同一个目录的，后来的自动加序号——引擎还没开始写，光看盘上
/// 有没有是看不出来的
fn compress_plan(
    jpegs: &[String],
    target: &str,
    priority: &str,
    filled_dir: &str,
) -> Vec<CompressJob> {
    let target = target.trim();
    if target.is_empty() {
        return Vec::new();
    }
    let mut planned: HashSet<PathBuf> = HashSet::new();
    jpegs
        .iter()
        .map(|source| {
            let name = format!(
                "{}{COMPRESSED_INFIX}{}",
                stem_of(source),
                product_extension(source)
            );
            let product = numbered_path(&output_in(source, filled_dir, &name), |candidate| {
                candidate.exists() || planned.contains(candidate)
            });
            planned.insert(product.clone());
            CompressJob {
                source: source.clone(),
                arguments: vec![
                    "image".to_owned(),
                    "compress".to_owned(),
                    source.clone(),
                    "--target-size".to_owned(),
                    target.to_owned(),
                    "--priority".to_owned(),
                    priority.to_owned(),
                    "--output".to_owned(),
                    product.to_string_lossy().into_owned(),
                ],
                product,
            }
        })
        .collect()
}

/// 提醒条的话：一张 JPG 都没有直说；只有一部分不是的点名几张
fn skipped_note(total: usize, skipped: usize) -> String {
    if skipped == total {
        NONE_IS_JPEG.to_owned()
    } else {
        format!(
            "其中 {skipped} 张不是 JPG，目标体积对它们不生效，已跳过——要压请先在「图片转换」转成 .jpg"
        )
    }
}

/// 压缩成功后任务卡上的摘要：「<产物名> · <压后体积>（原 <原体积>，缩至 N%）」——没缩尺寸的
/// 不带那一句；源本来就没超目标的直说；兜底降过画质的也说一声
fn summarize_compressed(reply: &Reply, task: &mut TaskInfo) {
    super::summarize(reply, task);
    let Some(data) = reply.data_value() else {
        return;
    };
    let Some(result) = task.result.as_mut() else {
        return;
    };
    let flag = |name: &str| data.get(name).and_then(Value::as_bool) == Some(true);
    let number = |name: &str| data.get(name).and_then(Value::as_i64);
    let note = if flag("already_fit") {
        "（源已达标）".to_owned()
    } else {
        let mut note = number("original_size_bytes")
            .filter(|original| *original > 0)
            .map_or_else(
                || "（".to_owned(),
                |original| format!("（原 {}", human_size(original as u64)),
            );
        if let Some(scale) = number("scale_percent").filter(|scale| *scale != 100) {
            note.push_str(&format!("，缩至 {scale}%"));
        }
        if data.get("strategy").and_then(Value::as_str) == Some("last-resort") {
            note.push_str("，画质已降级");
        }
        note.push('）');
        note
    };
    result.push_str(&note);
}

/// 图片压缩页
pub(crate) fn compress_page() -> impl IntoElement {
    let state = use_context::<ImageCompressState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    let has_inputs = move || !state.inputs.with(Vec::is_empty);
    // 「清空」跟着清单有无出现：页面函数本体只在搭页面时跑一次，这里读信号要包在 when 里
    let trailing = when(has_inputs, move || {
        toolkit::small_button(CLEAR_LABEL, move || state.clear())
    })
    .into_element();
    parts::scroll_page(
        view()
            .child(parts::lead_row_with(
                move || {
                    let inputs = state.inputs.with(Vec::clone);
                    lead_sentence(inputs.len(), human_size(state.sizes.total(&inputs)))
                },
                parts::browse_button(super::BROWSE_LABEL, move || {
                    toolkit::pick_files(COMPRESS_PICK_TITLE, move |paths| state.add(paths))
                }),
                Some(trailing),
            ))
            // 只有一张：预览画框 + 输入文件字段（与图片转换页同构）；多张：清单卡就是全部信息
            .child(when(
                move || state.inputs.with(Vec::len) == 1,
                move || state.preview.frame(),
            ))
            .child(when(
                move || state.inputs.with(Vec::len) == 1,
                move || single_field(state),
            ))
            .child(when(
                move || state.inputs.with(Vec::len) > 1,
                move || list_card(state),
            ))
            .child(
                toolkit::params()
                    .child(target_row(state))
                    .child(parts::setting_row_top(
                        "压缩策略",
                        "先牺牲哪个",
                        strategy_group(state),
                    ))
                    // 清单里有压不了的：说清楚是哪几张、怎么办（不派注定失败的任务）
                    .child(when(
                        move || skipped_of(state) > 0,
                        move || {
                            toolkit::warning_row(
                                move || {
                                    skipped_note(state.inputs.with(Vec::len), skipped_of(state))
                                },
                                FEEDBACK_TOP,
                            )
                        },
                    ))
                    // 输出位置：缺省各自落在源文件旁；填了就都落在那儿
                    .child(parts::setting_row(
                        super::OUTPUT_LABEL,
                        super::OUTPUT_HINT,
                        super::output_row_in(
                            state.location,
                            computed(move || plan::default_dir(&state.inputs.with(Vec::clone))),
                            pick_output(state.location),
                        ),
                    )),
            )
            .child(super::action_row(
                None,
                COMPRESS_LABEL,
                move || state.ready(),
                move || state.clear(),
                move || state.run(settings),
            )),
    )
}

/// 引导句：没选是「拖入要压缩的图片，或」，选了是「已准备的图片 N 项共 X，可拖拽加入或」
fn lead_sentence(inputs: usize, size_label: String) -> String {
    if inputs == 0 {
        format!("拖入要压缩的{NOUN}，或")
    } else {
        format!("已准备的{NOUN} {inputs} 项共 {size_label}，可拖拽加入或")
    }
}

/// 只有一张时的「输入文件」字段：提示是像素尺寸；拖到字段上的再并进清单（变成多张的清单）
fn single_field(state: ImageCompressState) -> impl IntoElement {
    let hint = state.preview.size_hint();
    parts::setting_row_with(
        super::INPUT_LABEL,
        move || hint.with(String::clone),
        toolkit::file_field(
            // 只有一张时预览记的就是它的路径
            state.preview.path,
            super::UNPICKED_LABEL,
            COMPRESS_PICK_TITLE,
            toolkit::FieldKind::File,
            state.sizes,
            move || toolkit::pick_files(COMPRESS_PICK_TITLE, move |paths| state.add(paths)),
            move |path: String| state.add(vec![PathBuf::from(path)]),
        ),
    )
}

/// 清单卡：不排序的清单（先后不影响结果）
fn list_card(state: ImageCompressState) -> impl IntoElement {
    parts::card()
        .mt(crate::ui::scale::sp(LIST_TOP))
        .overflow_hidden()
        .child(plain_list(state.inputs, state.sizes, move |path| {
            state.remove(path)
        }))
}

/// 清单里不是 JPG 的张数
fn skipped_of(state: ImageCompressState) -> usize {
    let total = state.inputs.with(Vec::len);
    total.saturating_sub(state.jpegs.with(Vec::len))
}

/// 「目标体积」这一行：档位下拉；选了「自定义」再出一个输入框（填错就地红字）
fn target_row(state: ImageCompressState) -> impl IntoElement {
    parts::setting_row(
        "目标体积",
        "压到多大",
        parts::setting_control(
            Some(state.target_issue()),
            view()
                .flex_row()
                .items_center()
                .gap(crate::ui::scale::sp(TARGET_GAP))
                .child(toolkit::dropdown(
                    "目标体积",
                    &TARGETS_WITH_CUSTOM,
                    TARGET_WIDTH,
                    move || target_option_value(state.target.get()).to_owned(),
                    {
                        move |chosen| {
                            if let Some(index) = TARGETS_WITH_CUSTOM
                                .iter()
                                .position(|(value, _)| *value == chosen)
                            {
                                state.target.set(index);
                            }
                        }
                    },
                ))
                .child(when(
                    move || state.target.with(|index| *index == CUSTOM_TARGET_INDEX),
                    move || {
                        input()
                            .value(move || Some(state.custom.get().into()))
                            .on_change(move |text: &String| state.custom.set(text.clone()))
                            .placeholder(CUSTOM_PLACEHOLDER)
                            .accessibility_label("自定义目标体积")
                            .app_class(Some(
                                format!("w-[{:.0}px]", crate::ui::scale::f(CUSTOM_WIDTH)).into(),
                            ))
                    },
                )),
        ),
    )
}

/// 下拉里的全部选项：档位 + 自定义
const TARGETS_WITH_CUSTOM: [(&str, &str); TARGETS.len() + 1] = {
    let mut options: [(&str, &str); TARGETS.len() + 1] = [("", ""); TARGETS.len() + 1];
    let mut option_idx = 0;
    while option_idx < TARGETS.len() {
        options[option_idx] = TARGETS[option_idx];
        option_idx += 1;
    }
    options[TARGETS.len()] = (CUSTOM_TARGET_VALUE, CUSTOM_TARGET_LABEL);
    options
};

/// 下拉此刻选中的值
fn target_option_value(target: usize) -> &'static str {
    TARGETS_WITH_CUSTOM[target.min(TARGETS.len())].0
}

/// 压缩策略：四项单选排成两列（各有取舍，全摆出来好比较）+ 选中那一项的一句说明
fn strategy_group(state: ImageCompressState) -> impl IntoElement {
    let chosen = state.strategy;
    let current = move || STRATEGIES[chosen.with(|index| (*index).min(STRATEGIES.len() - 1))];
    // 竖排但不给 `items_start`：给了子项就不拉伸，单选组会缩到一项那么窄（无头测试抓到的）
    view()
        .gap(crate::ui::scale::sp(STRATEGY_NOTE_TOP))
        .child(
            radio_group()
                .accessibility_label("压缩策略")
                .value(move || Some(SharedString::from(current().0)))
                .on_change(move |picked: &SharedString| {
                    if let Some(index) = STRATEGIES
                        .iter()
                        .position(|(value, _, _)| picked.as_ref() == *value)
                    {
                        state.strategy.set(index);
                    }
                })
                // 排成两列：方向、换行、间距都用样式方法直接落在组件根上。同样几个类写进
                // `app_class` 时实测四项挤成一行、组缩到内容那么窄（原因没深究）——别改回去
                .flex_row()
                .flex_wrap()
                .gap_x(crate::ui::scale::sp(STRATEGY_COLUMN_GAP))
                .gap_y(crate::ui::scale::sp(STRATEGY_ROW_GAP))
                .children(STRATEGIES.iter().map(|(value, title, _)| {
                    // 两列：每一项占一半，带 `flex-1` 才留得出中间的空当
                    view().flex_1().min_w(px(0.0)).child(
                        radio_group_item()
                            .value(*value)
                            // 可点的东西手型（组件库缺省是箭头）
                            .cursor(Cursor::Pointer)
                            .child(text(*title)),
                    )
                })),
        )
        .child(
            text(move || current().2.to_owned())
                .text_size(crate::ui::scale::st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
}

/// 「输出位置」的「选择」钮：弹选择框挑目录
fn pick_output(field: LocationField) -> impl Fn() + 'static {
    move || toolkit::pick_folder(super::OUTPUT_PICK_LABEL, move |dir| field.assign(dir))
}

// ── 新建 ──

/// 新建图片页的状态
#[derive(Clone, Copy)]
pub struct ImageNewState {
    /// 尺寸（必填）：WxH 像素 / WxH + mm|cm|in / 纸型
    pub size: Signal<String>,
    /// 底色；空 = 全透明
    pub color: Signal<String>,
    /// 打印密度；空 = 引擎的缺省 300
    pub ppi: Signal<String>,
    /// 产物文件名（扩展名定格式）；空 = 空白图.png
    pub name: Signal<String>,
    pub location: LocationField,
}

impl ImageNewState {
    /// 四行都空着
    pub fn new() -> Self {
        ImageNewState {
            size: signal(String::new()),
            color: signal(String::new()),
            ppi: signal(String::new()),
            name: signal(String::new()),
            location: LocationField::new(),
        }
    }

    /// 尺寸填得对不对（空着不算错，只是主按钮点不动）
    pub fn size_issue(&self) -> Memo<String> {
        issue_of(self.size, validate::validate_image_size)
    }

    pub fn color_issue(&self) -> Memo<String> {
        issue_of(self.color, validate::validate_image_color)
    }

    pub fn ppi_issue(&self) -> Memo<String> {
        issue_of(self.ppi, validate::validate_ppi)
    }

    /// 名字与底色对不对得上（JPG 这些存不了透明的格式不能配透明）
    pub fn name_issue(&self) -> Memo<String> {
        let state = *self;
        computed(move || {
            let name = state.name.with(String::clone);
            let color = state.color.with(String::clone);
            visible_issue(&validate::validate_blank_image(&name, &color), &name).to_owned()
        })
    }

    /// 尺寸填了，四行都没填错
    pub fn ready(&self) -> bool {
        !self.size.with(|size| size.trim().is_empty())
            && self.size_issue().with(String::is_empty)
            && self.color_issue().with(String::is_empty)
            && self.ppi_issue().with(String::is_empty)
            && self.name_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let (arguments, product) = self.plan().expect("就绪才派");
        launch(
            NEW_TITLE.to_owned(),
            NEW_VERB,
            arguments,
            &product,
            settings,
        );
    }

    /// 给引擎的参数与产物（尺寸空着时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        new_plan(
            &self.size.with_untracked(String::clone),
            &self.color.with_untracked(String::clone),
            &self.ppi.with_untracked(String::clone),
            &self.name.with_untracked(String::clone),
            &self.location.effective().with_untracked(String::clone),
            &desktop_dir(),
        )
    }
}

/// 给引擎的参数与产物：`image new <产物> <尺寸>`，颜色、打印密度填了才带。名字空 = 空白图.png
/// （引擎按扩展名定格式，没扩展名是 png）；目录空 = 桌面，相对目录按桌面算；同名不覆盖
fn new_plan(
    size: &str,
    color: &str,
    ppi: &str,
    name: &str,
    filled_dir: &str,
    desktop: &Path,
) -> Option<(Vec<String>, PathBuf)> {
    let size = size.trim();
    if size.is_empty() {
        return None;
    }
    let name = name.trim();
    let name = if name.is_empty() { DEFAULT_NAME } else { name };
    // 产物落在桌面下：拿桌面里的一个占位路径当「源」，目录按它算
    let anchor = desktop.join("_");
    let product = named_output(&anchor.to_string_lossy(), filled_dir, name);
    let mut arguments: Vec<String> = vec![
        "image".to_owned(),
        "new".to_owned(),
        product.to_string_lossy().into_owned(),
        size.to_owned(),
    ];
    for (flag, value) in [("--color", color), ("--ppi", ppi)] {
        let value = value.trim();
        if !value.is_empty() {
            arguments.extend([flag.to_owned(), value.to_owned()]);
        }
    }
    Some((arguments, product))
}

/// 新建图片页
pub(crate) fn new_page() -> impl IntoElement {
    let state = use_context::<ImageNewState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    parts::scroll_page(
        view()
            .child(toolkit::lead_text(NEW_LEAD))
            .child(
                toolkit::params()
                    .child(text_field_row(
                        "尺寸",
                        "800x600 / a4",
                        state.size,
                        SIZE_PLACEHOLDER,
                        Some(state.size_issue()),
                    ))
                    .child(text_field_row(
                        "颜色",
                        "留空=全透明",
                        state.color,
                        COLOR_PLACEHOLDER,
                        Some(state.color_issue()),
                    ))
                    .child(text_field_row(
                        "打印密度",
                        "配 mm/cm/in",
                        state.ppi,
                        PPI_PLACEHOLDER,
                        Some(state.ppi_issue()),
                    ))
                    .child(text_field_row(
                        "名字",
                        "扩展名定格式",
                        state.name,
                        NAME_PLACEHOLDER,
                        Some(state.name_issue()),
                    )),
            )
            .child(parts::setting_row(
                super::OUTPUT_LABEL,
                NEW_OUTPUT_HINT,
                super::output_row_in(
                    state.location,
                    computed(move || desktop_dir().to_string_lossy().into_owned()),
                    pick_output(state.location),
                ),
            ))
            .child(parts::cta_row().child(parts::primary_cta(
                NEW_LABEL,
                move || state.ready(),
                move || state.run(settings),
            ))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::TaskState;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn product_path(job: &CompressJob) -> String {
        job.product.to_string_lossy().into_owned()
    }

    /// 转换：产物是源旁（或填的位置）的同名新格式，同名不覆盖
    #[test]
    fn conversion_names_the_output_after_the_source() {
        let (arguments, product) = convert_plan("/tmp/照片.heic", ".png", "").unwrap();
        assert_eq!(
            arguments,
            strings(&["image", "convert", "/tmp/照片.heic", "/tmp/照片.png"])
        );
        assert_eq!(product, PathBuf::from("/tmp/照片.png"));

        let (arguments, _) = convert_plan("/tmp/a.jpg", ".webp", "/tmp/out").unwrap();
        assert_eq!(arguments.last().unwrap(), "/tmp/out/a.webp");
        assert_eq!(convert_plan("", ".png", ""), None);

        // 六种格式给出的扩展名都带点、都是小写（引擎按它定输出格式）
        for (extension, label) in FORMATS {
            assert!(extension.starts_with('.') && extension.len() > 1, "{label}");
            assert_eq!(extension.to_lowercase(), extension);
            assert!(!label.is_empty());
        }
    }

    /// 压缩：一张图一个任务，目标体积、策略、产物都在参数里；产物扩展名跟源文件，
    /// 不是 .jpg / .jpeg 的一律 .jpg；同一批里撞名的自动加序号
    #[test]
    fn compression_launches_one_task_per_jpeg() {
        let jobs = compress_plan(
            &strings(&["/tmp/a.jpg", "/tmp/b.jpeg", "/tmp/noext"]),
            "100KB",
            "size-first",
            "",
        );
        assert_eq!(jobs.len(), 3);
        assert_eq!(
            jobs[0].arguments,
            strings(&[
                "image",
                "compress",
                "/tmp/a.jpg",
                "--target-size",
                "100KB",
                "--priority",
                "size-first",
                "--output",
                "/tmp/a-compressed.jpg",
            ])
        );
        assert_eq!(jobs[1].source, "/tmp/b.jpeg");
        assert_eq!(product_path(&jobs[1]), "/tmp/b-compressed.jpeg");
        assert_eq!(
            product_path(&jobs[2]),
            "/tmp/noext-compressed.jpg",
            "没有扩展名的 JPEG 产物是 .jpg"
        );
        assert_eq!(
            compress_plan(
                &strings(&["/tmp/照片.JPG"]),
                "2MB",
                "quality-only",
                "/tmp/out"
            )[0]
            .arguments,
            strings(&[
                "image",
                "compress",
                "/tmp/照片.JPG",
                "--target-size",
                "2MB",
                "--priority",
                "quality-only",
                "--output",
                "/tmp/out/照片-compressed.JPG",
            ]),
            "填了输出位置就都落在那儿，扩展名大小写照旧"
        );

        // 两个同名基名的文件压到同一个目录：后一个加序号（都还不存在，只看盘上看不出来）
        let jobs = compress_plan(
            &strings(&["/x/a/photo.jpg", "/y/b/photo.jpg"]),
            "1MB",
            "size-first",
            "/out",
        );
        assert_eq!(product_path(&jobs[0]), "/out/photo-compressed.jpg");
        assert_eq!(product_path(&jobs[1]), "/out/photo-compressed 2.jpg");
        assert!(
            compress_plan(&strings(&["/tmp/a.jpg"]), "  ", "size-first", "").is_empty(),
            "目标体积空着不派"
        );
        assert_eq!(product_extension("/tmp/a.jpg"), ".jpg");
        assert_eq!(product_extension("/tmp/a.JPEG"), ".JPEG");
        assert_eq!(product_extension("/tmp/a.png"), ".jpg");
    }

    /// 摘要：压后体积 + 原体积，缩过尺寸的带缩到百分之几；源已达标、兜底降画质各有各的话
    #[test]
    fn compressed_summaries_say_what_it_cost() {
        let mut task = TaskInfo {
            id: "task-1".to_owned(),
            title: "a.jpg".to_owned(),
            verb: "压缩".to_owned(),
            state: TaskState::Running,
            percent: None,
            detail: String::new(),
            result: None,
            folder: None,
            product: None,
        };
        let reply = |data: &str| Reply {
            exit_code: 0,
            data: Some(data.to_owned()),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };
        summarize_compressed(
            &reply(
                r#"{"output":"/tmp/a-compressed.jpg","output_size_bytes":1974,"original_size_bytes":3955,"strategy":"size-first","scale_percent":64}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("a-compressed.jpg · 1.9KB（原 3.9KB，缩至 64%）")
        );

        summarize_compressed(
            &reply(
                r#"{"output":"/tmp/b-compressed.jpg","output_size_bytes":900,"original_size_bytes":3000,"strategy":"quality-only","scale_percent":100}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("b-compressed.jpg · 900B（原 2.9KB）"),
            "没缩尺寸不带那一句"
        );

        summarize_compressed(
            &reply(
                r#"{"output":"/tmp/c-compressed.jpg","output_size_bytes":3955,"original_size_bytes":3955,"already_fit":true}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("c-compressed.jpg · 3.9KB（源已达标）")
        );

        summarize_compressed(
            &reply(
                r#"{"output":"/tmp/d-compressed.jpg","output_size_bytes":500,"original_size_bytes":9000,"strategy":"last-resort","scale_percent":5}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("d-compressed.jpg · 500B（原 8.8KB，缩至 5%，画质已降级）")
        );
    }

    /// 引导句与提醒条
    #[test]
    fn sentences_name_the_count_or_the_skipped() {
        assert_eq!(lead_sentence(0, "0B".to_owned()), "拖入要压缩的图片，或");
        assert_eq!(
            lead_sentence(3, "2.3MB".to_owned()),
            "已准备的图片 3 项共 2.3MB，可拖拽加入或"
        );
        assert_eq!(skipped_note(2, 2), NONE_IS_JPEG);
        assert!(skipped_note(3, 1).starts_with("其中 1 张不是 JPG"));
    }

    /// 新建：尺寸必带，颜色、打印密度填了才带；名字空 = 空白图.png；目录空 = 桌面
    #[test]
    fn blank_images_are_named_and_placed_on_the_desktop_by_default() {
        let (arguments, product) =
            new_plan(" a4 ", "", "", "", "", Path::new("/Users/me/Desktop")).unwrap();
        assert_eq!(
            arguments,
            strings(&["image", "new", "/Users/me/Desktop/空白图.png", "a4"])
        );
        assert_eq!(product, PathBuf::from("/Users/me/Desktop/空白图.png"));

        let (arguments, _) = new_plan(
            "55x90mm",
            " #3344FF88 ",
            "300",
            " 证件照.webp ",
            "",
            Path::new("/Users/me/Desktop"),
        )
        .unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "image",
                "new",
                "/Users/me/Desktop/证件照.webp",
                "55x90mm",
                "--color",
                "#3344FF88",
                "--ppi",
                "300",
            ])
        );
        let (arguments, _) =
            new_plan("10x10", "", "", "", "sub", Path::new("/Users/me/Desktop")).unwrap();
        assert_eq!(
            arguments[2], "/Users/me/Desktop/sub/空白图.png",
            "相对目录按桌面算"
        );
        assert_eq!(new_plan("  ", "", "", "", "", Path::new("/tmp")), None);
    }

    /// 四种策略的值都是引擎认得的 `--priority`
    #[test]
    fn every_strategy_is_a_priority_the_engine_parses() {
        for (value, title, note) in STRATEGIES {
            assert!(matches!(
                value,
                "size-first" | "size-only" | "quality-first" | "quality-only"
            ));
            assert!(!title.is_empty() && !note.is_empty());
        }
        assert_eq!(STRATEGIES[0].0, "size-first", "缺省先缩尺寸");
        assert_eq!(TARGETS[0].0, "100KB", "缺省压到 100KB");
        assert_eq!(
            target_option_value(CUSTOM_TARGET_INDEX),
            CUSTOM_TARGET_VALUE
        );
        assert_eq!(TARGETS_WITH_CUSTOM.len(), CUSTOM_TARGET_INDEX + 1);
    }
}
