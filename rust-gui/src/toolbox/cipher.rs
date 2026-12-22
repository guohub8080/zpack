//! 加密 / 解密两页：同一套画面的两个方向——文本或文件两种输入方式，公钥加密、私钥解密。
//! 两个方向各一份状态（换页回来各自的输入还在）；给引擎的参数是纯函数，单测守着。
//!
//! 拖放是分区的：输入文件字段与钥匙字段各自是拖放目标，拖到哪个就填哪个。

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::{input, textarea};

use super::ToolResult;
use crate::background::spawn_detached;
use crate::paths::{parent_dir, resolve_beside};
use crate::sizing::Sizer;
use crate::ui::fields::LocationField;
use crate::ui::parts::{self, BODY_SIZE};
use crate::ui::scale::{self, sp, st};
use crate::ui::toolkit::{self, PARAM_ROW_GAP};

/// 段选「文本」的下标
pub(crate) const MODE_TEXT: usize = 0;

/// 段选「文件」的下标
const MODE_FILE: usize = 1;

/// 段选的两个名字（下标即 [`MODE_TEXT`] / [`MODE_FILE`]）
const MODE_NAMES: [&str; 2] = ["文本", "文件"];

/// 加密文件的后缀、解密文件的缺省后缀
const ENCRYPTED_SUFFIX: &str = ".enc";
const DECRYPTED_SUFFIX: &str = ".dec";

/// 空字段上的占位话
const NOTHING_PICKED: &str = "未选择";

/// 文本框：两行到六行封顶（再长在框里滚动）
const TEXT_MIN_HEIGHT: f32 = 48.0;
const TEXT_MAX_HEIGHT: f32 = 120.0;

/// 文本结果块：与参数区之间、标题行与文本框之间
const TEXT_BLOCK_TOP: f32 = 12.0;
const TEXT_BLOCK_GAP: f32 = 6.0;

/// context 里该有而没有时的提示
const NO_STATE: &str = "加密与解密的状态由根组件交下来";

/// 方向：公钥加密 / 私钥解密
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Encrypt,
    Decrypt,
}

impl Direction {
    /// 引导句
    fn lead(self) -> &'static str {
        match self {
            Direction::Encrypt => "公钥加密任意文件",
            Direction::Decrypt => "私钥解密还原文件",
        }
    }

    /// 文本方式的输入叫什么、下面那行提示、空着时的占位话
    fn text_label(self) -> &'static str {
        match self {
            Direction::Encrypt => "明文",
            Direction::Decrypt => "密文",
        }
    }

    fn text_hint(self) -> &'static str {
        match self {
            Direction::Encrypt => "要加密的内容",
            Direction::Decrypt => "Base64 文本",
        }
    }

    fn text_placeholder(self) -> &'static str {
        match self {
            Direction::Encrypt => "输入要加密的内容",
            Direction::Decrypt => "粘贴 Base64 密文",
        }
    }

    /// 文本方式的结果叫什么
    fn text_output_label(self) -> &'static str {
        match self {
            Direction::Encrypt => "密文（Base64）",
            Direction::Decrypt => "明文",
        }
    }

    /// 文件方式的输入叫什么、选它的框的标题
    fn file_label(self) -> &'static str {
        match self {
            Direction::Encrypt => "输入文件",
            Direction::Decrypt => "密文文件",
        }
    }

    fn file_pick_title(self) -> &'static str {
        match self {
            Direction::Encrypt => "选择输入文件",
            Direction::Decrypt => "选择密文文件",
        }
    }

    /// 钥匙叫什么、下面那行提示、选它的框的标题
    fn key_label(self) -> &'static str {
        match self {
            Direction::Encrypt => "公钥",
            Direction::Decrypt => "私钥",
        }
    }

    fn key_hint(self) -> &'static str {
        match self {
            Direction::Encrypt => "接收方的公钥",
            Direction::Decrypt => "你自己的私钥",
        }
    }

    fn key_pick_title(self) -> &'static str {
        match self {
            Direction::Encrypt => "选择公钥文件",
            Direction::Decrypt => "选择私钥文件",
        }
    }

    /// 主按钮上的字、给引擎的子命令
    fn cta(self) -> &'static str {
        match self {
            Direction::Encrypt => "加密",
            Direction::Decrypt => "解密",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Direction::Encrypt => "encrypt",
            Direction::Decrypt => "decrypt",
        }
    }

    /// 主按钮的无障碍名——钮上的字与侧栏的页名同名，靠它区分
    fn cta_name(self) -> &'static str {
        match self {
            Direction::Encrypt => "加密明文或文件",
            Direction::Decrypt => "解密密文或文件",
        }
    }

    /// 文件方式的缺省输出
    fn default_output(self, input: &str) -> String {
        match self {
            Direction::Encrypt => encrypted_output(input),
            Direction::Decrypt => decrypted_output(input),
        }
    }
}

/// 加密文件的缺省输出：输入旁的 `.enc`
fn encrypted_output(input: &str) -> String {
    format!("{input}{ENCRYPTED_SUFFIX}")
}

/// 解密文件的缺省输出：剥掉 `.enc` 再接 `.dec`，没有 `.enc` 就直接接
fn decrypted_output(input: &str) -> String {
    format!(
        "{}{DECRYPTED_SUFFIX}",
        input.strip_suffix(ENCRYPTED_SUFFIX).unwrap_or(input)
    )
}

/// 文本方式的参数：`crypto <encrypt|decrypt> --key-file <钥匙>`，内容走标准输入
fn text_arguments(direction: Direction, key: &str) -> Vec<String> {
    vec![
        "crypto".to_owned(),
        direction.verb().to_owned(),
        "--key-file".to_owned(),
        key.to_owned(),
    ]
}

/// 文件方式的参数：`crypto <encrypt|decrypt> --key-file <钥匙> --file <输入> --output <输出>`
fn file_arguments(direction: Direction, key: &str, source: &str, target: &str) -> Vec<String> {
    let mut arguments = text_arguments(direction, key);
    arguments.extend(["--file".to_owned(), source.to_owned()]);
    arguments.extend(["--output".to_owned(), target.to_owned()]);
    arguments
}

/// 这一次文件方式的输出写在哪：用户填了就是它（相对路径按输入文件所在目录算——从程序坞启动
/// 的壳没有工作目录可言），没填是缺省的输入旁
pub(crate) fn output_path(direction: Direction, source: &str, filled: &str) -> String {
    let filled = filled.trim();
    if filled.is_empty() {
        direction.default_output(source)
    } else {
        resolve_beside(filled, &parent_dir(source))
    }
}

/// 加密与解密两页的状态：两个方向各一份
#[derive(Clone, Copy)]
pub struct CipherState {
    pub encrypt: Side,
    pub decrypt: Side,
}

impl CipherState {
    /// 两个方向各一份空白：都在文本方式、没有输入
    pub fn new() -> Self {
        CipherState {
            encrypt: Side::new(Direction::Encrypt),
            decrypt: Side::new(Direction::Decrypt),
        }
    }
}

/// 一个方向的状态
#[derive(Clone, Copy)]
pub struct Side {
    direction: Direction,
    /// 输入方式：段选的下标（[`MODE_TEXT`] / [`MODE_FILE`]）
    pub mode: Signal<usize>,
    /// 文本方式的输入（明文 / 密文）
    pub text: Signal<String>,
    /// 文件方式的输入
    pub file: Signal<String>,
    /// 输入文件与钥匙文件的体积
    sizes: Sizer,
    /// 输出文件（用户填的）；没填 = 缺省在输入旁
    output: LocationField,
    /// 钥匙文件（公钥 / 私钥）
    pub key: Signal<String>,
    pub running: Signal<bool>,
    pub error: Signal<String>,
    /// 文本方式的结果（密文 / 明文）
    pub text_result: Signal<String>,
    /// 文件方式的结果
    pub file_result: Signal<Option<ToolResult>>,
}

impl Side {
    fn new(direction: Direction) -> Self {
        Side {
            direction,
            mode: signal(MODE_TEXT),
            text: signal(String::new()),
            file: signal(String::new()),
            sizes: Sizer::new(),
            output: LocationField::new(),
            key: signal(String::new()),
            running: signal(false),
            error: signal(String::new()),
            text_result: signal(String::new()),
            file_result: signal(None),
        }
    }

    /// 主按钮就绪：钥匙选了，而且当前方式的输入有内容
    fn ready(&self) -> bool {
        if self.key.with(String::is_empty) {
            return false;
        }
        if self.mode.with(|mode| *mode == MODE_FILE) {
            self.file.with(|file| !file.is_empty())
        } else {
            self.text.with(|text| !text.trim().is_empty())
        }
    }

    /// 文本方式此刻有没有东西可看：出了结果或出了错
    fn has_text_feedback(&self) -> bool {
        self.text_result.with(|result| !result.is_empty())
            || self.error.with(|error| !error.is_empty())
    }

    /// 换了输入文件：上一次的结果不挂在新的输入旁；输出没另外填过就回到缺省
    pub fn set_file(&self, path: String) {
        self.file.set(path.clone());
        self.file_result.set(None);
        if self.output.effective().with(String::is_empty) {
            self.output.clear();
        }
        self.sizes.measure(std::slice::from_ref(&path));
    }

    /// 换了钥匙：上一次的文件结果不挂在新的钥匙旁
    pub fn set_key(&self, path: String) {
        self.key.set(path.clone());
        self.file_result.set(None);
        self.sizes.measure(std::slice::from_ref(&path));
    }

    /// 跑起来。结果回来时输入已经换了（文字改过、文件或钥匙换了）就丢弃——不给新的输入
    /// 配上旧结果
    pub fn run(&self) {
        let key = self.key.with_untracked(String::clone);
        if key.is_empty() {
            return;
        }
        if self.mode.get_untracked() == MODE_TEXT {
            self.run_text(key);
        } else {
            self.run_file(key);
        }
    }

    fn run_text(&self, key: String) {
        let text = self.text.with_untracked(String::clone);
        if text.trim().is_empty() {
            return;
        }
        let state = *self;
        // 解密：粘贴来的密文常带首尾换行，去掉；加密的明文原样（空白也是内容）
        let fed = if self.direction == Direction::Decrypt {
            text.trim().to_owned()
        } else {
            text.clone()
        };
        state.running.set(true);
        state.error.set(String::new());
        state.text_result.set(String::new());
        super::run_text(
            text_arguments(self.direction, &key),
            Some(fed.into_bytes()),
            move |result| {
                state.running.set(false);
                let unchanged = state.text.with_untracked(|current| *current == text)
                    && state.key.with_untracked(|current| *current == key);
                if !unchanged {
                    return;
                }
                match result {
                    Ok(result) => state.text_result.set(result),
                    Err(reason) => state.error.set(reason),
                }
            },
        );
    }

    fn run_file(&self, key: String) {
        let source = self.file.with_untracked(String::clone);
        if source.is_empty() {
            return;
        }
        let filled = self.output.effective().with_untracked(String::clone);
        let target = output_path(self.direction, &source, &filled);
        let state = *self;
        state.running.set(true);
        state.error.set(String::new());
        state.file_result.set(None);
        super::run_tool(
            file_arguments(self.direction, &key, &source, &target),
            move |result| {
                state.running.set(false);
                let unchanged = state.file.with_untracked(|current| *current == source)
                    && state.key.with_untracked(|current| *current == key);
                if unchanged {
                    state.file_result.set(Some(result));
                }
            },
        );
    }
}

/// 加密页 / 解密页
pub(crate) fn page(direction: Direction) -> impl IntoElement {
    let state = use_context::<CipherState>().expect(NO_STATE);
    let side = match direction {
        Direction::Encrypt => state.encrypt,
        Direction::Decrypt => state.decrypt,
    };
    parts::scroll_page(
        view()
            .child(toolkit::lead_text(direction.lead()))
            .child(params(side))
            .child(feedback(side))
            .child(toolkit::tool_cta_named(
                Some(direction.cta_name()),
                direction.cta(),
                move || side.ready(),
                side.running,
                move || side.run(),
            )),
    )
}

/// 参数区：输入方式 → 当前方式的输入（文本框 / 文件与输出）→ 钥匙
fn params(side: Side) -> impl IntoElement {
    let direction = side.direction;
    toolkit::params()
        .child(parts::setting_row(
            "输入方式",
            "文本或文件",
            toolkit::segmented(
                "输入方式",
                &MODE_NAMES,
                move || side.mode.get(),
                move |index| side.mode.set(index),
            ),
        ))
        .child(
            when(
                move || side.mode.with(|mode| *mode == MODE_TEXT),
                move || text_row(side).into_element(),
            )
            .otherwise(move || file_rows(side).into_element()),
        )
        .child(parts::setting_row(
            direction.key_label(),
            direction.key_hint(),
            toolkit::file_field(
                side.key,
                NOTHING_PICKED,
                direction.key_pick_title(),
                toolkit::FieldKind::File,
                side.sizes,
                move || {
                    pick(side, side.direction.key_pick_title(), |side, path| {
                        side.set_key(path)
                    })
                },
                move |path| side.set_key(path),
            ),
        ))
}

/// 文本方式的输入
fn text_row(side: Side) -> impl IntoElement {
    parts::setting_row_top(
        side.direction.text_label(),
        side.direction.text_hint(),
        text_area(
            side.text,
            side.direction.text_placeholder(),
            side.direction.text_label(),
            false,
        ),
    )
}

/// 文件方式的输入与输出
fn file_rows(side: Side) -> impl IntoElement {
    let label = side.direction.file_label();
    view()
        .child(parts::setting_row(
            label,
            "拖入或选择",
            toolkit::file_field(
                side.file,
                NOTHING_PICKED,
                side.direction.file_pick_title(),
                toolkit::FieldKind::File,
                side.sizes,
                move || {
                    pick(side, side.direction.file_pick_title(), |side, path| {
                        side.set_file(path)
                    })
                },
                move |path| side.set_file(path),
            ),
        ))
        .child(parts::setting_row(
            "输出文件",
            "默认在输入旁",
            input()
                .value(move || Some(side.output.value.get().into()))
                .on_change(move |text: &String| side.output.set(text.clone()))
                .placeholder(move || {
                    Some(SharedString::from(format!(
                        "{}（默认）",
                        side.direction.default_output(&side.file.get())
                    )))
                })
                .accessibility_label("输出文件"),
        ))
}

/// 结果：文本方式是结果块（标题 + 复制钮 + 只读文本框；出了错换成错误行），文件方式是结果行
fn feedback(side: Side) -> impl IntoElement {
    view()
        .child(when(
            move || side.mode.with(|mode| *mode == MODE_TEXT) && side.has_text_feedback(),
            move || {
                view()
                    .mt(sp(TEXT_BLOCK_TOP))
                    .gap(sp(TEXT_BLOCK_GAP))
                    .child(
                        when(
                            move || side.error.with(|error| !error.is_empty()),
                            move || {
                                toolkit::error_row(move || side.error.get(), 0.0).into_element()
                            },
                        )
                        .otherwise(move || {
                            view()
                                .flex_row()
                                .items_center()
                                .gap(sp(PARAM_ROW_GAP))
                                .child(
                                    text(side.direction.text_output_label())
                                        .text_size(st(BODY_SIZE)),
                                )
                                .child(parts::copy_button(move || side.text_result.get()))
                                .into_element()
                        }),
                    )
                    .child(when(
                        move || side.error.with(String::is_empty),
                        move || {
                            text_area(
                                side.text_result,
                                side.direction.text_output_label(),
                                side.direction.text_output_label(),
                                true,
                            )
                            .into_element()
                        },
                    ))
            },
        ))
        .child(dynamic(move || {
            side.file_result.with(|result| {
                result
                    .as_ref()
                    .map(|result| toolkit::result_row(result.clone()))
            })
        }))
}

/// 明文 / 密文的文本框（结果的那一个是只读的）
fn text_area(
    value: Signal<String>,
    placeholder: &'static str,
    label: &'static str,
    readonly: bool,
) -> impl IntoElement {
    let min_h = scale::f(TEXT_MIN_HEIGHT);
    let max_h = scale::f(TEXT_MAX_HEIGHT);
    textarea()
        .value(move || Some(value.get().into()))
        .on_change(move |text: &String| value.set(text.clone()))
        .placeholder(placeholder)
        .readonly(readonly)
        .accessibility_label(label)
        .app_class(Some(
            format!("min-h-[{min_h:.0}px] max-h-[{max_h:.0}px]").into(),
        ))
}

/// 弹系统的选择框挑一个文件，选中了交给 `take`
fn pick(side: Side, title: &'static str, take: fn(Side, String)) {
    // 选择框开着的时候页面可能被换掉：选中的结果照样落进状态
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::files().title(title)).await;
        match picked {
            Ok(Some(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    take(side, path.to_string_lossy().into_owned());
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("选择文件没成：{error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Reply;
    use crate::toolbox::{text_of, tool_result_of};

    /// 一条结果：退出码与信封里的两段
    fn reply(exit_code: i32, data: Option<&str>, error_info: Option<&str>) -> Reply {
        Reply {
            exit_code,
            data: data.map(str::to_owned),
            error_info: error_info.map(str::to_owned),
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        }
    }

    /// 缺省输出：加密在输入旁接 `.enc`；解密剥掉 `.enc` 接 `.dec`，没有 `.enc` 就直接接
    #[test]
    fn default_outputs_sit_beside_the_input() {
        assert_eq!(encrypted_output("/tmp/报告.pdf"), "/tmp/报告.pdf.enc");
        assert_eq!(decrypted_output("/tmp/报告.pdf.enc"), "/tmp/报告.pdf.dec");
        assert_eq!(decrypted_output("/tmp/报告.pdf"), "/tmp/报告.pdf.dec");
        assert_eq!(
            decrypted_output("/tmp/a.enc.enc"),
            "/tmp/a.enc.dec",
            "只剥最后一层"
        );
    }

    /// 用户填的输出：原样用；相对路径按输入文件所在目录算；没填是缺省的输入旁
    #[test]
    fn typed_outputs_win_and_relative_ones_resolve_beside_the_input() {
        assert_eq!(
            output_path(Direction::Encrypt, "/tmp/in/a.pdf", " /elsewhere/out.enc "),
            "/elsewhere/out.enc"
        );
        assert_eq!(
            output_path(Direction::Decrypt, "/tmp/in/a.enc", "plain.txt"),
            "/tmp/in/plain.txt"
        );
        assert_eq!(
            output_path(Direction::Decrypt, "a.enc", "plain.txt"),
            "plain.txt",
            "输入自己就是相对路径：没有可依托的目录，照原样交给引擎"
        );
        assert_eq!(
            output_path(Direction::Encrypt, "/tmp/in/a.pdf", ""),
            "/tmp/in/a.pdf.enc"
        );
    }

    /// 参数：钥匙跟着 `--key-file`，文件方式再带输入与输出
    #[test]
    fn arguments_name_the_key_the_input_and_the_output() {
        assert_eq!(
            text_arguments(Direction::Encrypt, "/k/pub.pem"),
            vec![
                "crypto".to_owned(),
                "encrypt".to_owned(),
                "--key-file".to_owned(),
                "/k/pub.pem".to_owned()
            ]
        );
        assert_eq!(
            file_arguments(
                Direction::Decrypt,
                "/k/priv.pem",
                "/tmp/a.enc",
                "/tmp/a.dec"
            ),
            vec![
                "crypto".to_owned(),
                "decrypt".to_owned(),
                "--key-file".to_owned(),
                "/k/priv.pem".to_owned(),
                "--file".to_owned(),
                "/tmp/a.enc".to_owned(),
                "--output".to_owned(),
                "/tmp/a.dec".to_owned(),
            ]
        );
    }

    /// 两个方向各说各的话：同构镜像，没有一个字串用
    #[test]
    fn the_two_directions_say_different_things() {
        for (encrypt, decrypt) in [
            (Direction::Encrypt.lead(), Direction::Decrypt.lead()),
            (
                Direction::Encrypt.text_label(),
                Direction::Decrypt.text_label(),
            ),
            (
                Direction::Encrypt.text_hint(),
                Direction::Decrypt.text_hint(),
            ),
            (
                Direction::Encrypt.text_placeholder(),
                Direction::Decrypt.text_placeholder(),
            ),
            (
                Direction::Encrypt.text_output_label(),
                Direction::Decrypt.text_output_label(),
            ),
            (
                Direction::Encrypt.file_label(),
                Direction::Decrypt.file_label(),
            ),
            (
                Direction::Encrypt.file_pick_title(),
                Direction::Decrypt.file_pick_title(),
            ),
            (
                Direction::Encrypt.key_label(),
                Direction::Decrypt.key_label(),
            ),
            (Direction::Encrypt.key_hint(), Direction::Decrypt.key_hint()),
            (
                Direction::Encrypt.key_pick_title(),
                Direction::Decrypt.key_pick_title(),
            ),
            (Direction::Encrypt.cta(), Direction::Decrypt.cta()),
            (Direction::Encrypt.cta_name(), Direction::Decrypt.cta_name()),
        ] {
            assert_ne!(encrypt, decrypt, "{encrypt} 不该两个方向共用");
        }
    }

    /// 文件方式的结果：引擎把输出路径原样报回来，附言是体积；读不出产物当失败
    #[test]
    fn file_results_read_the_engine_envelope() {
        let done = tool_result_of(Ok(&reply(
            0,
            Some(r#"{"output":"/tmp/a.enc","size_bytes":344}"#),
            None,
        )));
        assert_eq!(done.summary(), "/tmp/a.enc  ·  344B");

        let rejected = tool_result_of(Ok(&reply(
            1,
            None,
            Some("无法解析公钥: 无法识别的公钥格式（需要 PEM 或 Base64 编码 PEM）"),
        )));
        assert_eq!(rejected.output, "");
        assert_eq!(
            rejected.error,
            "无法解析公钥: 无法识别的公钥格式（需要 PEM 或 Base64 编码 PEM）"
        );
    }

    /// 文本方式的结果：引擎补的末尾换行去掉；解密回来的明文原样
    #[test]
    fn text_results_drop_the_final_newline() {
        let mut encoded = reply(0, None, None);
        encoded.stdout = Some("aGVsbG8=\n".to_owned());
        assert_eq!(text_of(Ok(&encoded)), Ok("aGVsbG8=".to_owned()));

        let mut plain = reply(0, None, None);
        plain.stdout = Some("第一行\n第二行\n".to_owned());
        assert_eq!(text_of(Ok(&plain)), Ok("第一行\n第二行".to_owned()));
    }
}
