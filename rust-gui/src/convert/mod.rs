//! 转换族（PDF / Office / 图片 / 视频 / 音频）共用的底子：一个输入文件、输出位置（默认源文件旁）、
//! 主行动行、目标路径、派给处理台。页面只管收集输入、拼参数；观感与反馈在这里一处落实。
//!
//! 输入文件一律先过内容判格守卫：分类器认出它属于别的族才拦（说一声「格式不支持」），认不出的
//! 放行——引擎可能支持，由它裁决。

pub mod image;
pub mod media;
pub mod office;
pub mod pdf;
pub mod preview;

pub use image::{ImageCompressState, ImageConvertState, ImageNewState};
pub use media::{AudioCompressState, AudioConvertState, VideoCompressState, VideoConvertState};
pub use office::OfficeState;
pub use pdf::{PdfExtractState, PdfMergeState, PdfResizeState, PdfRotateState};
pub use preview::Preview;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::prelude::*;
use nsh_longbridge::{ToastKind, input, toast};

use crate::compress::plan::move_item;
use crate::engine::Reply;
use crate::format::human_size;
use crate::paths::{file_name, numbered_path, parent_dir, resolve_beside};
use crate::settings::SettingsStore;
use crate::sizing::Sizer;
use crate::sniff::{self, ContentKind};
use crate::tasks::{self, TaskInfo, TaskSpec};
use crate::ui::entry_row::entry_row;
use crate::ui::fields::{self, LocationField};
use crate::ui::icons::Art;
use crate::ui::parts;
use crate::ui::reorder_list::RowHover;
use crate::ui::toolkit::{self, FieldKind};
use crate::validate::visible_issue;

/// 输入文件没选时字段上的话
const UNPICKED_LABEL: &str = "未选择";

/// 信封里没给出产物时的摘要
const DONE_TEXT: &str = "转换完成";

/// 「输入文件」这一行的两个提示
const INPUT_LABEL: &str = "输入文件";
const INPUT_HINT: &str = "拖入或选择";

/// 输出位置这一行：标签、提示、字段与选择钮的名字
const OUTPUT_LABEL: &str = "输出位置";
const OUTPUT_HINT: &str = "默认为源文件旁";
const OUTPUT_PICK_LABEL: &str = "选择输出位置";

/// 「浏览选择…」钮与取消钮上的字
const BROWSE_LABEL: &str = "浏览选择…";
const CANCEL_LABEL: &str = "取消";

/// 单输入页的引导句：选定了是「已准备的<noun> 1 项共 <体积>，可拖拽替换，或」，没选是「拖入<noun>，或」
/// （页面一直露着，没选文件时不能说「已准备 1 项」）
fn single_lead_sentence(noun: &str, chosen: bool, size_label: String) -> String {
    if chosen {
        format!("已准备的{noun} 1 项共 {size_label}，可拖拽替换，或")
    } else {
        format!("拖入{noun}，或")
    }
}

/// 清单里一个文件此刻的体积标签（人读体积；没量过先按 0 算，量完自己刷新）
fn size_label_of(sizes: Sizer, path: String) -> impl Fn() -> String + 'static {
    sizes.label(path, false)
}

/// 清单收文件的判定（纯逻辑）：要并入的新路径、跳过了几个认出是别的族的、没收的文件夹叫什么。
/// `want` 族的与认不出的一律收（认不出的交给引擎裁决）；去重保序，清单里已有的不加
fn admit_paths(
    paths: Vec<PathBuf>,
    want: ContentKind,
    inputs: &[String],
) -> (Vec<String>, usize, Vec<String>) {
    let mut fresh: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    let mut folders: Vec<String> = Vec::new();
    for path in paths {
        if path.is_dir() {
            folders.push(file_name(&path.to_string_lossy()).to_owned());
            continue;
        }
        let found = sniff::classify_path(&path);
        if found.is_some() && found != Some(want) {
            skipped += 1;
            continue;
        }
        let path = path.to_string_lossy().into_owned();
        if !inputs.contains(&path) && !fresh.contains(&path) {
            fresh.push(path);
        }
    }
    (fresh, skipped, folders)
}

/// 清单收文件：按 [`admit_paths`] 收，文件夹与跳过了几个说一声
fn keep_kind(
    paths: Vec<PathBuf>,
    want: ContentKind,
    noun: &str,
    inputs: &Signal<Vec<String>>,
) -> Vec<String> {
    let existing = inputs.with_untracked(Vec::clone);
    let (fresh, skipped, folders) = admit_paths(paths, want, &existing);
    for folder in folders {
        toast(format!("{folder} 是文件夹，不是文件"))
            .kind(ToastKind::Error)
            .show();
    }
    if skipped > 0 {
        toast(format!("已跳过 {skipped} 个非{noun}文件")).show();
    }
    fresh
}

/// 一个输入文件：路径与体积
#[derive(Clone, Copy)]
pub struct Source {
    /// 选定的文件；空 = 没选
    pub path: Signal<String>,
    pub sizes: Sizer,
}

impl Source {
    /// 没选
    pub fn new() -> Self {
        Source {
            path: signal(String::new()),
            sizes: Sizer::new(),
        }
    }

    /// 此刻选的文件（空串 = 没选）
    pub fn get(&self) -> String {
        self.path.with(String::clone)
    }

    /// 选定 / 拖入一个文件：文件夹不收；内容认出是别的族也拒收——都说一声。返回收没收
    pub fn set(&self, path: String, want: ContentKind) -> bool {
        if Path::new(&path).is_dir() {
            toast(format!("{} 是文件夹，不是文件", file_name(&path)))
                .kind(ToastKind::Error)
                .show();
            return false;
        }
        if sniff::reject_if_foreign(Path::new(&path), want) {
            return false;
        }
        self.sizes.measure(std::slice::from_ref(&path));
        self.path.set(path);
        true
    }

    /// 清掉，回到没选
    pub fn clear(&self) {
        self.path.set(String::new());
        self.sizes.forget(&[]);
    }
}

/// 引导行：句子跟着选没选、体积量没量完变；行尾「浏览选择…」
pub fn lead_row(noun: &'static str, source: Source, browse: impl Fn() + 'static) -> AnyElement {
    let path = source.path;
    let sizes = source.sizes;
    parts::lead_row(
        move || {
            let chosen = path.with(String::clone);
            single_lead_sentence(noun, !chosen.is_empty(), sizes.label(chosen, false)())
        },
        parts::browse_button(BROWSE_LABEL, browse),
    )
    .into_element()
}

/// 「选择」钮：弹选择框挑一个文件，选中的交给 `take`
pub fn pick_one(title: &'static str, take: Rc<dyn Fn(String)>) -> Rc<dyn Fn()> {
    Rc::new(move || {
        let take = Rc::clone(&take);
        toolkit::pick_file(title, move |path| take(path))
    })
}

/// 「输入文件」字段：本身就是拖放目标（拖到字段上就填它），尾部「选择」钮
pub fn source_row(
    source: Source,
    want: ContentKind,
    pick_title: &'static str,
    on_pick: impl Fn() + 'static,
) -> impl IntoElement {
    source_row_in(
        source,
        move || INPUT_HINT.to_owned(),
        pick_title,
        on_pick,
        move |path| {
            source.set(path, want);
        },
    )
}

/// 同 [`source_row`]，左列的提示与「拖到字段上的文件交给谁」由页面给（图片页：提示换成像素尺寸，
/// 收到文件时连预览一起换）
pub fn source_row_in(
    source: Source,
    hint: impl Fn() -> String + 'static,
    pick_title: &'static str,
    on_pick: impl Fn() + 'static,
    on_drop: impl Fn(String) + 'static,
) -> impl IntoElement {
    parts::setting_row_with(
        INPUT_LABEL,
        hint,
        toolkit::file_field(
            source.path,
            UNPICKED_LABEL,
            pick_title,
            FieldKind::File,
            source.sizes,
            on_pick,
            on_drop,
        ),
    )
}

/// 「输出位置」：没填就是源文件旁
pub fn output_row(
    field: LocationField,
    source: Source,
    on_pick: impl Fn() + 'static,
) -> impl IntoElement {
    output_row_in(field, computed(move || parent_dir(&source.get())), on_pick)
}

/// 同 [`output_row`]，默认位置由调用方给（PDF 合并按首文件算）
pub fn output_row_in(
    field: LocationField,
    default_dir: Memo<String>,
    on_pick: impl Fn() + 'static,
) -> impl IntoElement {
    parts::setting_row(
        OUTPUT_LABEL,
        OUTPUT_HINT,
        fields::location_control(
            field,
            OUTPUT_PICK_LABEL,
            OUTPUT_LABEL,
            OUTPUT_PICK_LABEL,
            on_pick,
            default_dir,
        ),
    )
}

/// 一行文字输入：左列是名与提示，控件下面是校验红字（没有问题时不出）
pub fn text_field_row(
    label: &'static str,
    hint: &'static str,
    value: Signal<String>,
    placeholder: &'static str,
    issue: Option<Memo<String>>,
) -> impl IntoElement {
    parts::setting_row(
        label,
        hint,
        parts::setting_control(
            issue,
            input()
                .value(move || Some(value.get().into()))
                .on_change(move |text: &String| value.set(text.clone()))
                .placeholder(placeholder)
                .accessibility_label(label),
        ),
    )
}

/// 一行文字输入的校验（空着不算错——一进页面就红一片是噪音）
pub fn issue_of(value: Signal<String>, check: fn(&str) -> String) -> Memo<String> {
    computed(move || {
        let text = value.with(String::clone);
        visible_issue(&check(&text), &text).to_owned()
    })
}

/// 一行开关：左列是名与提示；`name` 是开关的无障碍名（钮上没有字，得另给）
pub fn switch_row(
    label: &'static str,
    hint: &'static str,
    name: &'static str,
    checked: Signal<bool>,
) -> impl IntoElement {
    toolkit::switch_row(label, move || hint.to_owned(), name, checked)
}

/// 单输入的转换页要的东西：由 [`single_page`] 拼成一页
pub struct SinglePage {
    /// 引导句里的叫法（PDF / 文档 / 图片…）
    pub noun: &'static str,
    pub source: Source,
    /// 输入文件该是哪一族（内容判格守卫）
    pub want: ContentKind,
    /// 「选择」钮与它弹出的选择框的名字
    pub pick_title: &'static str,
    /// 弹选择框
    pub pick: Rc<dyn Fn()>,
    /// 拖到输入文件字段上的文件交给谁。不给就是填进输入文件；图片页连预览一起换
    pub take: Option<Rc<dyn Fn(String)>>,
    /// 「输入文件」这一行的提示；不给是「拖入或选择」（图片页换成像素尺寸）
    pub hint: Option<Memo<String>>,
    /// 贴在输入文件字段上方的东西（图片页的预览画框）；没有就不占位
    pub above_source: Option<AnyElement>,
    /// 页面自己的几行，夹在输入文件与输出位置之间
    pub rows: Vec<AnyElement>,
    pub location: LocationField,
    /// 主按钮上的字
    pub run_label: &'static str,
    /// 主按钮的无障碍名：钮上的字与侧栏的页名撞车时另给一个（「旋转」）
    pub cta_name: Option<&'static str>,
    /// 主按钮点不点得动
    pub ready: Box<dyn Fn() -> bool>,
    /// 取消：回到空态
    pub reset: Box<dyn Fn()>,
    /// 派任务
    pub run: Box<dyn Fn()>,
}

/// 单输入的转换页：引导行 +（可选）输入文件上方的画框 + 输入文件 + 页面自己的几行 + 输出位置 + 主行动行
pub fn single_page(parts: SinglePage) -> AnyElement {
    let pick_output = {
        let field = parts.location;
        move || toolkit::pick_folder(OUTPUT_PICK_LABEL, move |dir| field.assign(dir))
    };
    // 引导行与输入文件字段各放一个「选择」钮：同一件事（`Rc<dyn Fn>` 自己不是闭包，要包一层）
    let pick = {
        let pick = Rc::clone(&parts.pick);
        move || pick()
    };
    // 拖到字段上的文件：页面点名了接收方就交它，否则填进输入文件
    let take = parts.take.unwrap_or_else(|| {
        let source = parts.source;
        let want = parts.want;
        Rc::new(move |path: String| {
            source.set(path, want);
        })
    });
    let taken = {
        let take = Rc::clone(&take);
        move |path: String| take(path)
    };
    let hint = parts
        .hint
        .unwrap_or_else(|| computed(move || INPUT_HINT.to_owned()));
    parts::scroll_page(
        view()
            .child(lead_row(parts.noun, parts.source, pick.clone()))
            .children(parts.above_source)
            .child(
                toolkit::params()
                    .child(source_row_in(
                        parts.source,
                        move || hint.with(String::clone),
                        parts.pick_title,
                        pick,
                        taken,
                    ))
                    .children(parts.rows)
                    .child(output_row(parts.location, parts.source, pick_output)),
            )
            .child(action_row(
                parts.cta_name,
                parts.run_label,
                parts.ready,
                parts.reset,
                parts.run,
            )),
    )
    .into_element()
}

/// 主行动行：取消（回到空态）+ 主按钮（就绪才点得动）。`name` 是主按钮的无障碍名，不另给就是
/// 钮上的字
pub fn action_row(
    name: Option<&'static str>,
    label: &'static str,
    ready: impl Fn() -> bool + 'static,
    reset: impl Fn() + 'static,
    run: impl Fn() + 'static,
) -> impl IntoElement {
    parts::cta_row()
        .child(parts::cancel_button(CANCEL_LABEL, reset))
        .child(parts::primary_cta_named(name, label, ready, run))
}

/// 文件清单的一行（放在可拖拽排序的清单里）：类型图钉 + 完整路径 + 行尾的体积槽；
/// `count` 是清单此刻的项数（末行不画分隔线）
pub fn file_row(
    sizes: Sizer,
    path: ReadSignal<String>,
    index: ReadSignal<usize>,
    count: Memo<usize>,
    on_remove: impl Fn(&str) + 'static,
) -> AnyElement {
    let shown_path = path.with_untracked(String::clone);
    let size_label = size_label_of(sizes, shown_path.clone());
    let hovered = use_context::<RowHover>()
        .map(|RowHover(hovered)| hovered)
        .unwrap_or_else(|| signal(false));
    // 清单增减后末行会换人：分隔线跟着现在的位置走
    let last = computed(move || index.get() + 1 == count.get());
    entry_row(
        hovered,
        shown_path.clone(),
        Art::File,
        size_label,
        move || on_remove(&shown_path),
        last,
    )
}

/// 清单里把第 `from` 项挪到第 `to` 项的位置上（越界不动）
pub fn reorder(inputs: &Signal<Vec<String>>, from: usize, to: usize) {
    inputs.update(|items| {
        move_item(items, from, to);
    });
}

/// 目标路径：目录（填了就是它，否则源文件旁；相对的目录按源文件旁算）+ 源基名 + `suffix`；
/// 已存在自动加序号（同名不覆盖）
pub fn output_path(source: &str, filled_dir: &str, suffix: &str) -> PathBuf {
    named_output(source, filled_dir, &format!("{}{suffix}", stem_of(source)))
}

/// 源文件的基名（去掉最后一个扩展名）；没有基名就照原样
pub fn stem_of(source: &str) -> String {
    Path::new(source)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.to_owned())
}

/// 指名产物：目录同 [`output_path`]，文件名由调用方给全（带扩展名）；已存在自动加序号
pub fn named_output(beside_source: &str, filled_dir: &str, name: &str) -> PathBuf {
    numbered_path(&output_in(beside_source, filled_dir, name), |candidate| {
        candidate.exists()
    })
}

/// 同 [`named_output`] 但不加序号——「占没占」由调用方判（一次派几个任务时，这一批已经点名
/// 的产物也算占着）
pub fn output_in(beside_source: &str, filled_dir: &str, name: &str) -> PathBuf {
    let beside = parent_dir(beside_source);
    let filled_dir = filled_dir.trim();
    let dir = if filled_dir.is_empty() {
        PathBuf::from(&beside)
    } else {
        PathBuf::from(resolve_beside(filled_dir, &beside))
    };
    dir.join(name)
}

/// 派给处理台：标题是 `title`，产物是 `product`；成功后从信封里读产物与体积
pub fn launch(
    title: String,
    verb: &'static str,
    args: Vec<String>,
    product: &Path,
    settings: SettingsStore,
) {
    launch_summarizing(title, verb, args, product, settings, summarize);
}

/// 同 [`launch`]，成功后的摘要由页面给（图片压缩要说原体积、缩到百分之几）
pub fn launch_summarizing(
    title: String,
    verb: &'static str,
    args: Vec<String>,
    product: &Path,
    settings: SettingsStore,
    summarize: fn(&Reply, &mut TaskInfo),
) {
    let product_text = product.to_string_lossy().into_owned();
    let folder = parent_dir(&product_text);
    let spec = TaskSpec {
        title,
        verb,
        args,
        working_dir: Some(PathBuf::from(&folder)),
        folder: Some(folder),
        product: Some(product_text),
        partial_archive: None,
        summarize,
    };
    if let Err(reason) = tasks::launch(spec, settings.get().done_policy) {
        toast(reason).kind(ToastKind::Error).show();
    }
}

/// 信封里说是哪个引擎转出来的 → 给人看的叫法。只有 Office 的本机套件出这个字段（勾了几个
/// 引擎时，说清楚最后是谁转的）；内置引擎不出
fn engine_label(engine: &str) -> Option<&'static str> {
    match engine {
        "msoffice" => Some("Microsoft Office"),
        "wps" => Some("WPS"),
        "libreoffice" => Some("LibreOffice"),
        _ => None,
    }
}

/// 转换成功后从信封里读产物与体积：产物以引擎为准；体积字段两种命名都认（多数命令出
/// `size_bytes`，图片转换 / 压缩 / 新建出 `output_size_bytes`），都没给就去量产物。
/// 信封点名了引擎时摘要带上它
pub fn summarize(reply: &Reply, task: &mut TaskInfo) {
    let Some(output) = reply.data_str("output") else {
        task.result = Some(DONE_TEXT.to_owned());
        return;
    };
    task.product = Some(output.clone());
    task.folder = Some(parent_dir(&output));
    let mut size = reply
        .data_u64("size_bytes")
        .or_else(|| reply.data_u64("output_size_bytes"))
        .unwrap_or(0);
    if size == 0 {
        size = std::fs::metadata(&output)
            .map(|meta| meta.len())
            .unwrap_or(0);
    }
    let mut parts: Vec<String> = Vec::new();
    if size > 0 {
        parts.push(format!("{} · {}", file_name(&output), human_size(size)));
    }
    if let Some(label) = reply.data_str("engine").as_deref().and_then(engine_label) {
        parts.push(label.to_owned());
    }
    task.result = Some(if parts.is_empty() {
        DONE_TEXT.to_owned()
    } else {
        parts.join(" · ")
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::TaskState;

    /// 一个用例一个草稿目录
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "zpack-convert-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            Scratch(dir)
        }

        fn text(&self, relative: &str) -> String {
            self.0.join(relative).to_str().unwrap().to_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 目标路径：没填目录就是源文件旁 + 源基名 + 后缀；填了落在那儿；相对目录按源文件旁算；
    /// 同名不覆盖——已存在自动加序号
    #[test]
    fn output_paths_land_beside_the_source_unless_told_otherwise() {
        let scratch = Scratch::new();
        std::fs::create_dir_all(scratch.0.join("input")).unwrap();
        let source = scratch.text("input/report.pdf");
        std::fs::write(&source, "x").unwrap();
        let elsewhere = scratch.text("elsewhere");

        assert_eq!(
            output_path(&source, " \n", "-rotated.pdf"),
            scratch.0.join("input/report-rotated.pdf")
        );
        assert_eq!(
            output_path(&source, &elsewhere, ".pdf"),
            scratch.0.join("elsewhere/report.pdf"),
        );
        assert_eq!(
            output_path(&source, "nested", ".pdf"),
            scratch.0.join("input/nested/report.pdf"),
            "相对目录按源文件旁算"
        );
        std::fs::write(scratch.0.join("input/report-rotated.pdf"), "x").unwrap();
        assert_eq!(
            output_path(&source, "", "-rotated.pdf"),
            scratch.0.join("input/report-rotated 2.pdf"),
            "同名不覆盖"
        );
    }

    /// 摘要：产物名 + 体积；体积字段两种命名都认，都没给就去量产物；没有产物字段说「转换完成」
    #[test]
    fn summarize_reads_the_product_and_either_size_field() {
        let scratch = Scratch::new();
        let product = scratch.text("out.pdf");
        std::fs::write(&product, vec![b'x'; 12]).unwrap();
        let mut task = TaskInfo {
            id: "task-1".to_owned(),
            title: "a.pdf".to_owned(),
            verb: "转换".to_owned(),
            state: TaskState::Running,
            percent: None,
            detail: String::new(),
            result: None,
            folder: Some("/guessed".to_owned()),
            product: Some("/guessed".to_owned()),
        };
        let reply = |data: &str| Reply {
            exit_code: 0,
            data: Some(data.replace("{out}", &product)),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };

        summarize(&reply(r#"{"output":"{out}","size_bytes":344}"#), &mut task);
        assert_eq!(task.result.as_deref(), Some("out.pdf · 344B"));
        assert_eq!(task.product.as_deref(), Some(product.as_str()));
        assert_eq!(
            task.folder.as_deref(),
            Some(scratch.0.to_str().unwrap()),
            "产物目录以信封为准"
        );

        summarize(
            &reply(r#"{"output":"{out}","output_size_bytes":900}"#),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("out.pdf · 900B"));

        // 信封点名了引擎：摘要带上是谁转的
        summarize(
            &reply(r#"{"output":"{out}","size_bytes":344,"engine":"libreoffice"}"#),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("out.pdf · 344B · LibreOffice"));

        // 体积字段没给：量产物
        summarize(&reply(r#"{"output":"{out}"}"#), &mut task);
        assert_eq!(task.result.as_deref(), Some("out.pdf · 12B"));

        // 没有产物字段：上一轮的产物不动，摘要说「转换完成」
        summarize(&reply("{}"), &mut task);
        assert_eq!(task.result.as_deref(), Some(DONE_TEXT));
    }

    /// 单输入页的引导句：没选文件不谎报「已准备 1 项」
    #[test]
    fn the_lead_sentence_does_not_claim_a_file_that_is_not_there() {
        assert_eq!(
            single_lead_sentence("PDF", false, "9KB".to_owned()),
            "拖入PDF，或"
        );
        assert_eq!(
            single_lead_sentence("PDF", true, "9KB".to_owned()),
            "已准备的PDF 1 项共 9KB，可拖拽替换，或"
        );
    }

    /// 清单收文件：认出是别的族的跳过，认不出的与要的族收下；文件夹不收；重复的不加；
    /// 清单原有的顺序不动
    #[test]
    fn a_list_keeps_its_kind_and_dedupes() {
        let scratch = Scratch::new();
        std::fs::write(scratch.text("a.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(scratch.text("b.pdf"), b"%PDF-1.7").unwrap();
        std::fs::write(scratch.text("note.txt"), b"plain text").unwrap();
        std::fs::write(scratch.text("odd.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::create_dir_all(scratch.0.join("folder")).unwrap();
        let inputs = scratch.text("a.pdf");

        let paths = |names: &[&str]| -> Vec<PathBuf> {
            names.iter().map(|name| scratch.0.join(name)).collect()
        };
        let (fresh, skipped, folders) = admit_paths(
            paths(&["a.pdf", "b.pdf", "note.txt", "odd.bin", "folder"]),
            ContentKind::Pdf,
            std::slice::from_ref(&inputs),
        );
        // a 已在清单里不加；纯文本认得出不是 PDF，跳过；认不出的 odd.bin 放行
        assert_eq!(fresh, vec![scratch.text("b.pdf"), scratch.text("odd.bin")]);
        assert_eq!(skipped, 1);
        assert_eq!(folders, vec!["folder".to_owned()]);
    }
}
