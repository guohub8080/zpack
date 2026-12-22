//! 生成密钥页：RSA 公钥私钥对——长度段选、名字、保存位置；结果是一张卡：两把钥匙各一行
//! （点文件名 = 复制全路径、各自一个「在 Finder 中显示」钮），底行是保存位置（点击复制）。
//!
//! 密钥文件已经在了就不跑引擎、当场红行——引擎同样拒绝覆盖，这里省一次起进程。

use std::path::{Path, PathBuf};

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::input;

use super::ToolResult;
use crate::background::spawn_detached;
use crate::paths::{file_name, home_dir, parent_dir, resolve_beside};
use crate::sizing::Sizer;
use crate::ui::colors;
use crate::ui::icons::Art;
use crate::ui::parts::{self, BODY_SIZE, SIZE_LABEL_SIZE};
use crate::ui::scale::{sp, st};
use crate::ui::toolkit;

/// 密钥长度档（段选顺序即此顺序）
pub(crate) const BITS_OPTIONS: [&str; 3] = ["1024", "2048", "4096"];

/// 缺省的长度档：2048
const DEFAULT_BITS_INDEX: usize = 1;

/// 名字空着时的文件名前缀
const DEFAULT_NAME: &str = "keypair";

/// 保存位置空着时的目录：桌面；字段上显示的话
const DESKTOP: &str = "Desktop";
const DESKTOP_LABEL: &str = "桌面";

/// 引擎在前缀后面接的两个后缀
const PRIVATE_SUFFIX: &str = "_private.pem";
const PUBLIC_SUFFIX: &str = "_public.pem";

/// 结果卡的上距、圆角；卡内各行左右内边距
const CARD_TOP: f32 = 12.0;
const CARD_PAD_X: f32 = 12.0;

/// 头行、钥匙行、底行的上下内边距
const HEAD_PAD_Y: f32 = 8.0;
const ERROR_PAD_Y: f32 = 10.0;

/// 卡里图标、行内文字之间的距离；钥匙行之间的分隔线粗细
const CARD_ART_SIZE: f32 = 13.0;
const CARD_ROW_GAP: f32 = 8.0;
const SEPARATOR_WIDTH: f32 = 1.0;

/// 钥匙行里文件名钮、底行里目录钮的高
const LINK_HEIGHT: f32 = 24.0;
const FOOTER_LINK_HEIGHT: f32 = 20.0;

/// 点文件名 / 目录之后的话
const COPIED_PATH: &str = "已复制路径";

/// 底行的底色：悬停底色淡化到这么多
const FOOTER_TINT: f32 = 0.35;

/// context 里该有而没有时的提示
const NO_STATE: &str = "生成密钥的状态由根组件交下来";

/// 密钥文件写到哪：`<目录>/<名字>`，引擎在它后面接 `_private.pem` 与 `_public.pem`。
/// 名字空着是 keypair；目录空着是桌面；相对目录按家目录算（从程序坞启动的壳没有工作目录）
pub(crate) fn key_prefix(dir: &str, name: &str, home: &Path) -> PathBuf {
    let name = name.trim();
    let name = if name.is_empty() { DEFAULT_NAME } else { name };
    let dir = dir.trim();
    let dir = if dir.is_empty() {
        home.join(DESKTOP)
    } else {
        PathBuf::from(resolve_beside(dir, &home.to_string_lossy()))
    };
    dir.join(name)
}

/// 已经在的密钥文件（两把里先撞上的那把）；都不在是 None
pub(crate) fn existing_key(prefix: &Path) -> Option<PathBuf> {
    [PRIVATE_SUFFIX, PUBLIC_SUFFIX]
        .into_iter()
        .map(|suffix| PathBuf::from(format!("{}{suffix}", prefix.to_string_lossy().into_owned())))
        .find(|path| path.exists())
}

/// 给引擎的参数：`crypto genkey --bits <位数> --output <前缀>`
pub(crate) fn arguments(bits: &str, prefix: &Path) -> Vec<String> {
    vec![
        "crypto".to_owned(),
        "genkey".to_owned(),
        "--bits".to_owned(),
        bits.to_owned(),
        "--output".to_owned(),
        prefix.to_string_lossy().into_owned(),
    ]
}

/// 主按钮的无障碍名——钮上的字与侧栏的页名同名，靠它区分
const CTA_NAME: &str = "生成公钥私钥对";

/// 结果卡头行的话
fn generated_line(bits: &str) -> String {
    format!("已生成 {bits} 位密钥对")
}

/// 生成密钥页的状态
#[derive(Clone, Copy)]
pub struct KeysState {
    /// 密钥长度：段选的下标
    pub bits: Signal<usize>,
    /// 文件名前缀；空 = keypair
    pub name: Signal<String>,
    /// 保存位置（用户填的）；空 = 桌面
    pub dir: Signal<String>,
    pub running: Signal<bool>,
    /// 结果卡：成功带两把钥匙，失败带原因
    pub result: Signal<Option<ToolResult>>,
    /// 结果卡那一次用的位数（头行按它说，不读现在的段选）
    pub result_bits: Signal<String>,
}

impl KeysState {
    /// 缺省 2048 位、没有名字、存到桌面
    pub fn new() -> Self {
        KeysState {
            bits: signal(DEFAULT_BITS_INDEX),
            name: signal(String::new()),
            dir: signal(String::new()),
            running: signal(false),
            result: signal(None),
            result_bits: signal(String::new()),
        }
    }

    /// 选定保存位置
    pub fn set_dir(&self, path: String) {
        self.dir.set(path);
    }

    /// 生成密钥对。两把钥匙里任一把已经在：不跑引擎，当场红行
    pub fn run(&self) {
        let bits = BITS_OPTIONS[self.bits.get_untracked()];
        let prefix = key_prefix(
            &self.dir.with_untracked(String::clone),
            &self.name.with_untracked(String::clone),
            &home_dir(),
        );
        self.running.set(true);
        self.result.set(None);
        self.result_bits.set(bits.to_owned());
        if let Some(existing) = existing_key(&prefix) {
            self.running.set(false);
            self.result.set(Some(ToolResult::failed(format!(
                "密钥文件已存在: {}",
                existing.display()
            ))));
            return;
        }
        let state = *self;
        super::run_tool(arguments(bits, &prefix), move |result| {
            state.running.set(false);
            state.result.set(Some(result));
        });
    }
}

/// 生成密钥页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<KeysState>().expect(NO_STATE);
    parts::scroll_page(
        view()
            .child(toolkit::lead_text("生成 RSA 公钥私钥对"))
            .child(
                toolkit::params()
                    .child(parts::setting_row(
                        "密钥长度",
                        "更安全也更慢",
                        toolkit::segmented(
                            "密钥长度",
                            &BITS_OPTIONS,
                            move || state.bits.get(),
                            move |index| state.bits.set(index),
                        ),
                    ))
                    .child(parts::setting_row("名字", "文件名前缀", name_input(state)))
                    .child(parts::setting_row(
                        "保存位置",
                        "默认桌面",
                        toolkit::file_field(
                            state.dir,
                            DESKTOP_LABEL,
                            "选择保存位置",
                            toolkit::FieldKind::Folder,
                            Sizer::new(),
                            move || pick_dir(state),
                            move |path| state.set_dir(path),
                        ),
                    )),
            )
            .child(dynamic(move || {
                state
                    .result
                    .with(|result| result.as_ref().map(|result| result_card(state, result)))
            }))
            .child(toolkit::tool_cta_named(
                Some(CTA_NAME),
                "生成密钥",
                || true,
                state.running,
                move || state.run(),
            )),
    )
}

/// 文件名前缀的输入框
fn name_input(state: KeysState) -> impl IntoElement {
    input()
        .value(move || Some(state.name.get().into()))
        .on_change(move |text: &String| state.name.set(text.clone()))
        .placeholder("keypair（默认）")
        .accessibility_label("名字")
}

/// 弹系统的选择框挑一个目录当保存位置
fn pick_dir(state: KeysState) {
    // 选择框开着的时候页面可能被换掉：选中的目录照样落进保存位置
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::folders().title("选择保存位置")).await;
        match picked {
            Ok(Some(paths)) => {
                if let Some(dir) = paths.into_iter().next() {
                    state.set_dir(dir.to_string_lossy().into_owned());
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("选择保存位置没成：{error}"),
        }
    });
}

/// 结果卡：失败是红叉与原因；成功是头行 + 私钥行 + 公钥行 + 底行的保存位置
fn result_card(state: KeysState, result: &ToolResult) -> AnyElement {
    if !result.error.is_empty() {
        let reason = result.error.clone();
        return parts::card()
            .mt(sp(CARD_TOP))
            .overflow_hidden()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(sp(CARD_ROW_GAP))
                    .px(sp(CARD_PAD_X))
                    .py(sp(ERROR_PAD_Y))
                    .child(Art::Error.view(CARD_ART_SIZE))
                    .child(
                        text(reason)
                            .text_size(st(BODY_SIZE))
                            .text_color(colors::danger())
                            .flex_1()
                            .min_w(px(0.0)),
                    ),
            )
            .into_element();
    }
    let saved = parent_dir(&result.output);
    parts::card()
        .mt(sp(CARD_TOP))
        .overflow_hidden()
        .child(card_head(generated_line(
            &state.result_bits.with(String::clone),
        )))
        .child(key_row(Art::KeyPrivate, "私钥", result.output.clone()))
        .child(view().w_full().h(px(SEPARATOR_WIDTH)).bg(colors::border()))
        .child(key_row(Art::KeyPublic, "公钥", result.extra.clone()))
        .child(footer_row(saved))
        .into_element()
}

/// 卡的头行：对钩 +「已生成 N 位密钥对」
fn card_head(line: String) -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .gap(sp(CARD_ROW_GAP))
        .px(sp(CARD_PAD_X))
        .py(sp(HEAD_PAD_Y))
        .border_b_1()
        .border_color(colors::border())
        .child(Art::Done.view(CARD_ART_SIZE))
        .child(text(line).text_size(st(BODY_SIZE)))
        .into_element()
}

/// 钥匙行：图钉 + 名分 + 文件名（点 = 复制全路径）+「在 Finder 中显示」
fn key_row(art: Art, label: &'static str, path: String) -> AnyElement {
    let shown = file_name(&path).to_owned();
    let to_reveal = path.clone();
    view()
        .flex_row()
        .items_center()
        .gap(sp(CARD_ROW_GAP))
        .px(sp(CARD_PAD_X))
        .py(sp(HEAD_PAD_Y))
        .child(art.view(CARD_ART_SIZE))
        .child(text(label).text_size(st(BODY_SIZE)).flex_none())
        .child(toolkit::text_link_button(
            move || shown.clone(),
            label,
            LINK_HEIGHT,
            BODY_SIZE,
            colors::accent(),
            move || parts::copy_showing(path.clone(), COPIED_PATH),
        ))
        .child(toolkit::reveal_button(move || to_reveal.clone()))
        .into_element()
}

/// 底行：浅灰底上的「保存位置」与目录（点 = 复制）
fn footer_row(dir: String) -> AnyElement {
    let shown = dir.clone();
    view()
        .flex_row()
        .items_center()
        .gap(sp(CARD_ROW_GAP))
        .px(sp(CARD_PAD_X))
        .py(sp(HEAD_PAD_Y))
        .bg(colors::surface_hover().opacity(FOOTER_TINT))
        .child(
            text("保存位置")
                .text_size(st(SIZE_LABEL_SIZE))
                .text_color(colors::text_muted())
                .flex_none(),
        )
        .child(toolkit::text_link_button(
            move || shown.clone(),
            "保存位置",
            FOOTER_LINK_HEIGHT,
            SIZE_LABEL_SIZE,
            colors::text_muted(),
            move || parts::copy_showing(dir.clone(), COPIED_PATH),
        ))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 密钥文件写到哪：名字空着是 keypair、目录空着是桌面；相对目录按家目录算；空白不算填过
    #[test]
    fn key_files_go_under_the_prefix() {
        let home = Path::new("/Users/me");
        assert_eq!(
            key_prefix("", "  ", home),
            PathBuf::from("/Users/me/Desktop/keypair")
        );
        assert_eq!(
            key_prefix(" /tmp/keys ", " team ", home),
            PathBuf::from("/tmp/keys/team")
        );
        assert_eq!(
            key_prefix("keys", "a", home),
            PathBuf::from("/Users/me/keys/a"),
            "相对目录按家目录算，不交给没有工作目录的引擎"
        );
        assert_eq!(
            key_prefix("/abs", "a/b", home),
            PathBuf::from("/abs/a/b"),
            "名字里的斜杠原样交给引擎"
        );
    }

    /// 两把钥匙任一把在就算在；都不在是 None
    #[test]
    fn an_existing_key_is_spotted_before_the_engine_runs() {
        let dir =
            std::env::temp_dir().join(format!("zpack-keys-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("free")).expect("建目录");
        assert_eq!(existing_key(&dir.join("free/none")), None);

        std::fs::write(dir.join("free/taken_public.pem"), "key").expect("写文件");
        assert_eq!(
            existing_key(&dir.join("free/taken")),
            Some(dir.join("free/taken_public.pem"))
        );
        std::fs::write(dir.join("free/taken_private.pem"), "key").expect("写文件");
        assert_eq!(
            existing_key(&dir.join("free/taken")),
            Some(dir.join("free/taken_private.pem")),
            "两把都在先报私钥"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 参数：位数与前缀原样给引擎
    #[test]
    fn arguments_name_the_bits_and_the_prefix() {
        assert_eq!(
            arguments("4096", Path::new("/tmp/keys/team")),
            vec![
                "crypto".to_owned(),
                "genkey".to_owned(),
                "--bits".to_owned(),
                "4096".to_owned(),
                "--output".to_owned(),
                "/tmp/keys/team".to_owned(),
            ]
        );
        assert_eq!(generated_line("2048"), "已生成 2048 位密钥对");
    }

    /// 保存位置是从引擎报回来的私钥路径里取的目录
    #[test]
    fn the_save_directory_is_read_off_the_private_key() {
        assert_eq!(parent_dir("/tmp/keys/team_private.pem"), "/tmp/keys");
        assert_eq!(file_name("/tmp/keys/team_private.pem"), "team_private.pem");
    }
}
