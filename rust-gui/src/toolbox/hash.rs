//! 文件哈希页：一批文件的清单、算法、单文件时可填的期望值；结果是每个文件一张卡
//! （完整路径 + 算法徽标 + 匹配与否 + 复制钮 + 哈希）。
//!
//! 清单收文件不收文件夹——引擎只对文件算哈希，拖进来的文件夹当场说一声、不入列。

use std::path::PathBuf;

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::{SelectItem, input, select, toast};

use super::Hashes;
use crate::background::spawn_detached;
use crate::format::human_size;
use crate::sizing::Sizer;
use crate::ui::colors;
use crate::ui::entry_row::plain_list;
use crate::ui::icons::Art;
use crate::ui::parts::{self, SIZE_LABEL_SIZE};
use crate::ui::scale::{self, sp, st};
use crate::ui::toolkit::{self, FEEDBACK_TOP};
use crate::validate::validate_hex_hash;

/// 算法下拉的选项（值即引擎的算法名，显示大写）
pub(crate) const ALGORITHMS: [&str; 7] = [
    "md5", "sha1", "sha224", "sha256", "sha384", "sha512", "crc32",
];

/// 缺省算法：SHA256
const DEFAULT_ALGORITHM_INDEX: usize = 3;

/// 期望值空着时的占位话
const EXPECT_PLACEHOLDER: &str = "0000000000000000…（可选）";

/// 引导行的「浏览选择…」与它弹出的选择框标题；行尾的「清空」；主按钮
const BROWSE_LABEL: &str = "浏览选择…";
const BROWSE_TITLE: &str = "选择要计算哈希的文件";
const CLEAR_LABEL: &str = "清空";
const RUN_LABEL: &str = "计算哈希";

/// 判定的话
const MATCHED_LABEL: &str = "匹配";
const MISMATCHED_LABEL: &str = "不匹配";
const COPIED_HASH: &str = "已复制哈希值";

/// 清单卡的上距；结果卡的上距、内边距与行间；卡里图标与头行的间距
const LIST_TOP: f32 = 12.0;
const RESULT_TOP: f32 = 10.0;
const CARD_PAD_Y: f32 = 10.0;
const CARD_PAD_X: f32 = 12.0;
const CARD_GAP: f32 = 4.0;
const CARD_ART_SIZE: f32 = 14.0;
const CARD_HEAD_GAP: f32 = 8.0;

/// 算法下拉的最小宽
const SELECT_MIN_WIDTH: f32 = 130.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "文件哈希的状态由根组件交下来";

/// 一个文件的哈希结果（卡片按它画）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashResult {
    /// 文件的完整路径
    pub path: String,
    pub size: u64,
    /// 十六进制小写
    pub hash: String,
    /// 计算时用的算法（大写）——徽标按它显示，不读现在的下拉
    pub algo: String,
    /// `--expect` 的判定；没校验是 None
    pub matched: Option<bool>,
}

/// 文件哈希页的状态
#[derive(Clone, Copy)]
pub struct HashState {
    /// 待校验的文件；文件夹不入列
    pub inputs: Signal<Vec<String>>,
    pub sizes: Sizer,
    /// 算法：下拉的下标
    pub algorithm: Signal<usize>,
    /// 期望值；空 = 只计算
    pub expect: Signal<String>,
    pub running: Signal<bool>,
    pub results: Signal<Vec<HashResult>>,
    pub error: Signal<String>,
}

impl HashState {
    /// 空清单、SHA256、没有期望值
    pub fn new() -> Self {
        HashState {
            inputs: signal(Vec::new()),
            sizes: Sizer::new(),
            algorithm: signal(DEFAULT_ALGORITHM_INDEX),
            expect: signal(String::new()),
            running: signal(false),
            results: signal(Vec::new()),
            error: signal(String::new()),
        }
    }

    /// 此刻选的算法名（引擎的写法，小写）
    fn algorithm_name(&self) -> &'static str {
        ALGORITHMS[self.algorithm.with(|index| *index)]
    }

    /// 期望值填得对不对（空串 = 没问题）
    fn expect_issue(&self) -> Memo<String> {
        let state = *self;
        computed(move || {
            validate_hex_hash(&state.expect.with(String::clone), state.algorithm_name())
        })
    }

    /// 往清单里加：引擎只对文件算哈希——文件夹不入列，当场说一声；重复的不加。
    /// 清单一变，上一次的结果就不挂着了
    pub fn add_files(&self, paths: Vec<PathBuf>) {
        let (fresh, skipped) = self.inputs.with_untracked(|inputs| {
            let mut fresh: Vec<String> = Vec::new();
            let mut skipped = 0usize;
            for path in paths {
                if path.is_dir() {
                    skipped += 1;
                    continue;
                }
                let text = path.to_string_lossy();
                let path = crate::paths::trim_trailing_separator(&text).to_owned();
                if !path.is_empty() && !inputs.contains(&path) && !fresh.contains(&path) {
                    fresh.push(path);
                }
            }
            (fresh, skipped)
        });
        if skipped > 0 {
            toast(format!("已忽略 {skipped} 个文件夹——哈希只对文件计算")).show();
        }
        if fresh.is_empty() && skipped == 0 {
            return;
        }
        if !fresh.is_empty() {
            self.sizes.measure(&fresh);
            self.inputs.update(|inputs| inputs.extend(fresh));
        }
        self.results.set(Vec::new());
        self.error.set(String::new());
    }

    /// 从清单里移出一项
    pub fn remove(&self, path: &str) {
        self.inputs
            .update(|inputs| inputs.retain(|input| input != path));
        self.sizes.forget(&self.inputs.with_untracked(Vec::clone));
        self.results.set(Vec::new());
        self.error.set(String::new());
    }

    /// 清空：清单、结果、期望值都回到空（算法保留）
    pub fn clear(&self) {
        self.inputs.set(Vec::new());
        self.sizes.forget(&[]);
        self.results.set(Vec::new());
        self.error.set(String::new());
        self.expect.set(String::new());
    }

    /// 算哈希。只有一个文件、又填了期望值时带上 `--expect`。计算期间清单变了：这批结果对应的
    /// 是旧清单，不挂到新清单下
    pub fn run(&self) {
        let inputs = self.inputs.with_untracked(Vec::clone);
        if inputs.is_empty() {
            return;
        }
        let algorithm = self.algorithm_name();
        let expected = (inputs.len() == 1)
            .then(|| {
                self.expect
                    .with_untracked(|expect| expect.trim().to_lowercase())
            })
            .filter(|expect| !expect.is_empty());
        let state = *self;
        state.running.set(true);
        state.results.set(Vec::new());
        state.error.set(String::new());
        super::run_hashes(
            arguments(algorithm, &inputs, expected.as_deref()),
            move |outcome| {
                state.running.set(false);
                if state.inputs.with_untracked(|current| *current != inputs) {
                    return;
                }
                match outcome {
                    Ok(hashes) => state.results.set(to_results(hashes, algorithm)),
                    Err(reason) => state.error.set(reason),
                }
            },
        );
    }
}

/// 给引擎的参数：`hash --algorithm <算法> <文件…>`，带期望值时再加上 `--expect`
fn arguments(algorithm: &str, inputs: &[String], expected: Option<&str>) -> Vec<String> {
    let mut arguments: Vec<String> = vec![
        "hash".to_owned(),
        "--algorithm".to_owned(),
        algorithm.to_owned(),
    ];
    arguments.extend(inputs.iter().cloned());
    if let Some(expected) = expected {
        arguments.extend(["--expect".to_owned(), expected.to_owned()]);
    }
    arguments
}

/// 引擎的结果 → 卡片：算法按大写记下，判定跟着每一条
fn to_results(hashes: Hashes, algorithm: &str) -> Vec<HashResult> {
    let matched = hashes.matched;
    hashes
        .entries
        .into_iter()
        .map(|entry| HashResult {
            path: entry.path,
            size: entry.size,
            hash: entry.hash,
            algo: algorithm.to_uppercase(),
            matched,
        })
        .collect()
}

/// 引导行的状态句：几项、共多大
fn lead_sentence(state: HashState) -> String {
    let inputs = state.inputs.with(Vec::clone);
    format!(
        "已准备的待校验文件 {} 项共 {}，可拖拽加入或",
        inputs.len(),
        human_size(state.sizes.total(&inputs))
    )
}

/// 文件哈希页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<HashState>().expect(NO_STATE);
    let issue = state.expect_issue();
    let has_inputs = move || !state.inputs.with(Vec::is_empty);
    // 「清空」跟着清单有无出现：页面函数本体只在搭页面时跑一次，这里读信号要包在 when 里
    let trailing = when(has_inputs, move || {
        toolkit::small_button(CLEAR_LABEL, move || state.clear())
    })
    .into_element();
    parts::scroll_page(
        view()
            .child(parts::lead_row_with(
                move || lead_sentence(state),
                parts::browse_button(BROWSE_LABEL, move || browse(state)),
                Some(trailing),
            ))
            .child(when(has_inputs, move || list_card(state)))
            .child(parts::setting_row(
                "算法",
                "哈希族",
                algorithm_select(state),
            ))
            .child(when(
                move || state.inputs.with(Vec::len) == 1,
                move || expect_row(state, issue),
            ))
            .child(when(
                move || !state.error.with(String::is_empty),
                move || toolkit::error_row(move || state.error.get(), FEEDBACK_TOP),
            ))
            .child(dynamic(move || {
                let cards: Vec<AnyElement> = state
                    .results
                    .with(|results| results.iter().map(result_card).collect());
                view().children(cards).into_element()
            }))
            .child(parts::cta_row().child(parts::primary_cta(
                RUN_LABEL,
                move || has_inputs() && issue.with(String::is_empty) && !state.running.get(),
                move || state.run(),
            ))),
    )
}

/// 清单卡：不可拖拽排序的清单
fn list_card(state: HashState) -> impl IntoElement {
    parts::card()
        .mt(sp(LIST_TOP))
        .overflow_hidden()
        .child(plain_list(state.inputs, state.sizes, move |path| {
            state.remove(path)
        }))
}

/// 算法下拉：显示大写
fn algorithm_select(state: HashState) -> impl IntoElement {
    select()
        // 可点的东西手型：库在触发器上钉了箭头，要改的是触发器
        .trigger_style(|style| style.cursor(Cursor::Pointer))
        .items(
            ALGORITHMS
                .iter()
                .map(|name| SelectItem::new(*name, name.to_uppercase()))
                .collect::<Vec<SelectItem>>(),
        )
        .value(move || Some(SharedString::from(state.algorithm_name())))
        .on_change(move |chosen: &Option<SharedString>| {
            if let Some(index) = chosen
                .as_deref()
                .and_then(|chosen| ALGORITHMS.iter().position(|name| *name == chosen))
            {
                state.algorithm.set(index);
            }
        })
        .accessibility_label("算法")
        .app_class(Some(
            format!("min-w-[{:.0}px]", scale::f(SELECT_MIN_WIDTH)).into(),
        ))
}

/// 期望值：留空只计算；填错了红字在下面（位数与字符按当前算法判）
fn expect_row(state: HashState, issue: Memo<String>) -> impl IntoElement {
    parts::setting_row(
        "期望值",
        "留空=只计算",
        parts::setting_control(
            Some(issue),
            input()
                .value(move || Some(state.expect.get().into()))
                .on_change(move |text: &String| state.expect.set(text.clone()))
                .placeholder(EXPECT_PLACEHOLDER)
                .accessibility_label("期望值"),
        ),
    )
}

/// 一个文件的结果卡：对钩 + 完整路径 + 算法徽标 +（校验时）匹配与否 + 复制钮；下面是哈希
fn result_card(result: &HashResult) -> AnyElement {
    let hash = result.hash.clone();
    let verdict = result.matched.map(|matched| {
        let (label, ink) = if matched {
            (MATCHED_LABEL, colors::success())
        } else {
            (MISMATCHED_LABEL, colors::danger())
        };
        text(label)
            .text_size(st(SIZE_LABEL_SIZE))
            .text_color(ink)
            .into_element()
    });
    parts::card()
        .mt(sp(RESULT_TOP))
        .px(sp(CARD_PAD_X))
        .py(sp(CARD_PAD_Y))
        .gap(sp(CARD_GAP))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(sp(CARD_HEAD_GAP))
                .child(Art::Done.view(CARD_ART_SIZE))
                .child(parts::path_cell(result.path.clone()))
                .child(toolkit::algo_badge(&result.algo))
                .children(verdict)
                .child(toolkit::small_copy_button(
                    move || hash.clone(),
                    COPIED_HASH,
                )),
        )
        .child(
            text(result.hash.clone())
                .font_family(crate::assets::MONO)
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted()),
        )
        .into_element()
}

/// 弹系统的选择框挑文件（可多选），选中的并入清单
fn browse(state: HashState) {
    // 选择框开着的时候页面可能被换掉：选中的结果照样进清单
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::files().multiple(true).title(BROWSE_TITLE)).await;
        match picked {
            Ok(Some(paths)) => state.add_files(paths),
            Ok(None) => {}
            Err(error) => log::warn!("选择文件没成：{error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Reply;
    use crate::toolbox::hashes_of;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 参数：算法跟在 `--algorithm` 后，文件随后；期望值只在点名时带
    #[test]
    fn arguments_list_the_algorithm_the_files_and_the_expectation() {
        assert_eq!(
            arguments("sha256", &strings(&["/a.txt", "/b.txt"]), None),
            strings(&["hash", "--algorithm", "sha256", "/a.txt", "/b.txt"])
        );
        assert_eq!(
            arguments("md5", &strings(&["/a.txt"]), Some("d41d8cd9")),
            strings(&[
                "hash",
                "--algorithm",
                "md5",
                "/a.txt",
                "--expect",
                "d41d8cd9"
            ])
        );
    }

    /// 缺省算法是 SHA256；下拉里每一项都有它该有的十六进制位数（期望值的校验认得它们）
    #[test]
    fn every_offered_algorithm_has_a_known_hash_length() {
        assert_eq!(ALGORITHMS[DEFAULT_ALGORITHM_INDEX], "sha256");
        for name in ALGORITHMS {
            assert!(
                crate::validate::hash_hex_length(name).is_some(),
                "{name} 的期望值位数表里没有"
            );
        }
    }

    /// 引擎的结果 → 卡片：路径、体积、哈希照搬；算法按大写记下，判定（不匹配也是）跟着每一条
    #[test]
    fn results_mirror_the_engine_entries() {
        let reply = Reply {
            exit_code: 1,
            data: Some(
                r#"{"is_match":false,"algorithm":"sha1","files":[{"path":"/a.txt","size_bytes":12,"hash":"e19446d7"}],"expected":"00000000"}"#
                    .to_owned(),
            ),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };
        let hashes = hashes_of(Ok(&reply)).expect("不匹配也读得出结果");
        assert_eq!(
            to_results(hashes, "sha1"),
            vec![HashResult {
                path: "/a.txt".to_owned(),
                size: 12,
                hash: "e19446d7".to_owned(),
                algo: "SHA1".to_owned(),
                matched: Some(false),
            }]
        );
    }
}
