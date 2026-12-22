//! zpack 桌面壳（NSH 的 Rust 模式）。
//!
//! 壳是「厚 UX、薄引擎」：界面在这里，数据一律起 `zpack` 子进程、经 stdout 的 JSON 契约回读，
//! 引擎层零感知 GUI 的存在。设计见 rust-gui/DESIGN.md，架构见 SPEC.md。
//!
//! 这个文件只放模块声明、根组件与应用根的装配。

mod archive;
mod background;
mod burn;
mod compress;
mod convert;
mod extract;
mod sizing;
pub use zpack_gui_engine::validate;
pub(crate) use zpack_gui_engine::{engine, format, paths};

#[cfg(test)]
mod headless;

mod assets;
mod nav;
mod pages;
mod settings;
mod shell;
mod sniff;
mod tasks;
mod toolbox;
mod ui;

use std::sync::{Arc, LazyLock};

use nsh_core::desktop::{CloseReason, TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{current_window, on_app_quit, on_reopen};
// 清单里的 `window`（建窗口）与序言里的 `window`（窗口的尺寸）同名：前者在这里换名
use nsh_core::element::desktop::window as app_window;
use nsh_core::element::{Root, Tokens};
use nsh_core::geometry::{px, size};
use nsh_core::prelude::*;

use nsh_longbridge::{ToastOffset, ToastPlacement};

use crate::convert::{
    AudioCompressState, AudioConvertState, ImageCompressState, ImageConvertState, ImageNewState,
    OfficeState, PdfExtractState, PdfMergeState, PdfResizeState, PdfRotateState,
    VideoCompressState, VideoConvertState,
};
use crate::toolbox::{Base64State, CipherState, HashState, KeysState, RandomState};
use crate::ui::colors;

/// 应用 id（与 nsh.json 的 `"id"` 一致）：设置与窗口位置按它存放。
pub const APP_ID: &str = "top.guohub.zpack-gui";

/// macOS 的标题栏高：红绿灯落在这一条里（nsh.json 的 `window.titleBar.height` 写的也是它）。
pub const TITLE_BAR_HEIGHT_MACOS: f32 = 52.0;

/// Windows / Linux 的标题栏高：与系统的窗口控制钮带同高（36 是原生比例，52 会把钮拉成巨钮）。
pub const TITLE_BAR_HEIGHT_OTHER: f32 = 36.0;

/// 主窗口标题栏的高，按平台
pub const TITLE_BAR_HEIGHT: f32 = if cfg!(target_os = "macos") {
    TITLE_BAR_HEIGHT_MACOS
} else {
    TITLE_BAR_HEIGHT_OTHER
};

/// 主窗口打开时的大小（与 nsh.json 的 `window.defaultSize` 一致）。
pub const DEFAULT_SIZE: (f32, f32) = (900.0, 580.0);

/// 主窗口的最小大小（与 nsh.json 的 `window.minSize` 一致）。
pub const MIN_SIZE: (f32, f32) = (720.0, 480.0);

/// 应用的设计令牌：theme.json 随二进制内嵌。
const THEME_JSON: &str = include_str!("../theme.json");

/// 应用的清单（nsh.json 随二进制内嵌，单测拿它核对窗口常量）。
#[cfg(test)]
const MANIFEST_JSON: &str = include_str!("../nsh.json");

/// 应用的 UI 集合：`nsh run` 与 `nsh package` 从这里拿根组件和字体清单。
#[native_module("zpack/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.assets(assets!());
}

/// 应用的根。字体与主题随根走——`cargo run` 编出来的程序没有 nsh 的运行器替它读 nsh.json，
/// 无头测试也从这里起；`nsh run` / `nsh package` 则各自从清单登记同一批文件。
pub fn root() -> Root {
    let mut root = Root::of::<App>().app_id(APP_ID).tokens(base_tokens());
    for face in assets::FACES {
        root = root.font(Arc::<[u8]>::from(face.data));
    }
    root
}

/// theme.json 的基准令牌（100%），解析一次。
pub(crate) fn base_tokens() -> Tokens {
    static TOKENS: LazyLock<Tokens> = LazyLock::new(|| {
        nsh_base::Theme::from_json(THEME_JSON)
            .expect("theme.json 随二进制内嵌，单测守着它能解析")
            .into_tokens()
    });
    TOKENS.clone()
}

/// 应用的根组件：主窗口。
#[component]
pub fn App() -> impl IntoElement {
    let settings = settings::SettingsStore::load();
    // 记着的外观来源与界面缩放在窗口建起来之前就施加
    settings::apply_stored_appearance(settings);
    settings::apply_stored_scale(settings);
    provide_context(settings);
    // 缩放快捷键（Ctrl/Cmd + +/-/0）：任何页面随时调档并落盘
    on_key("mod+=", move |_| settings.zoom_in());
    on_key("mod+shift+=", move |_| settings.zoom_in());
    on_key("mod+-", move |_| settings.zoom_out());
    on_key("mod+0", move |_| settings.zoom_reset());
    // 压缩台的状态也由根组件建一份：换页回来清单还在
    let compress_state = compress::CompressState::new();
    provide_context(compress_state);
    // 解压台同理：换页回来选定的归档与体检结果还在
    let extract_state = extract::ExtractState::new();
    provide_context(extract_state);
    // 刻录光盘页同理：清单、卷标与上一次数到的刻录机换页回来还在
    provide_context(burn::BurnState::new());
    // 归档浏览同理：选定的归档、内容清单与校验结论换页回来还在
    provide_context(archive::ArchiveState::new());
    // 加密与编码六页同理：加解密共用一份（两个方向各一半），其余各一份
    provide_context(CipherState::new());
    provide_context(KeysState::new());
    provide_context(Base64State::new());
    provide_context(HashState::new());
    provide_context(RandomState::new());
    // 文档家族五页同理：PDF 四页各一份，Office 转换一份（探测出的引擎清单与勾选换页回来还在）
    provide_context(PdfMergeState::new());
    provide_context(PdfExtractState::new());
    provide_context(OfficeState::new());
    provide_context(PdfRotateState::new());
    provide_context(PdfResizeState::new());
    // 图片家族三页同理：转换、压缩各一份（预览画框跟着各自的输入），新建一份
    provide_context(ImageConvertState::new());
    provide_context(ImageCompressState::new());
    provide_context(ImageNewState::new());
    // 视频与音频四页同理：各一份
    provide_context(VideoConvertState::new());
    provide_context(VideoCompressState::new());
    provide_context(AudioConvertState::new());
    provide_context(AudioCompressState::new());
    // 应用退出：在跑的任务都请求取消（不等它们收尾——这里只有一眨眼的工夫）
    on_app_quit(|| {
        tasks::cancel_all();
        async {}
    });
    // 开发辅助（不设环境变量时什么都不做）：点名初始页、把一个文件当作拖进当前页、
    // 预填样例任务卡与样例清单
    nav::open_initial_page();
    nav::drop_initial_file();
    tasks::seed_demo_tasks();
    compress::view::seed_sample_inputs();
    app_window()
        .id("main")
        .default_size(size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)))
        .restore_bounds(true)
        .attributes(window_attributes())
        .content(|| {
            // 窗口的句柄只在渲染期间取得到：先留住
            let window = current_window();
            // macOS：点红绿灯只把窗口藏起来——应用留在程序坞，在跑的任务接着跑，程序坞点一下
            // 再回来。Windows / Linux 关窗即退出（上面那条退出钩子先请求取消）
            if cfg!(target_os = "macos") {
                let hidden = window.clone();
                window.on_close_press(move |_: CloseReason| hidden.hide());
                let shown = window.clone();
                on_reopen(move || shown.show());
            }
            dynamic(move || {
                // 订阅界面缩放档位：切档位即整壳重排，所有页面状态留在 context 里不丢
                let _scale = ui::scale::signal().get();
                untracked(|| {
                    view()
                        .flex_1()
                        .bg(colors::background())
                        .text_color(colors::text())
                        .child(shell::shell())
                        .child(toast_stack())
                })
            })
        })
}

/// 提示浮层与标题栏之间
const TOAST_TOP_GAP: f32 = 8.0;

/// 提示浮层：停在顶边正中、标题栏之下。组件库缺省停在右下角——那里是每一页的主行动行，一条
/// 长长的失败原因会把主按钮挡上四秒（点下去落空）；右上角压着引导行行尾的「浏览选择…」。顶边
/// 正中只盖到引导句的文字，钮都在它两头。提示自己要接滑动手势，没法做成点得穿
fn toast_stack() -> impl IntoElement {
    nsh_longbridge::toaster()
        .placement(ToastPlacement::TopCenter)
        .offset(ToastOffset {
            top: Some(f64::from(
                ui::scale::title_bar_height() + ui::scale::f(TOAST_TOP_GAP),
            )),
            ..ToastOffset::default()
        })
}

/// 主窗口的属性：系统标题栏藏掉、自绘一条；最小尺寸。
pub fn window_attributes() -> WindowAttributes {
    let mut title_bar = TitleBarOptions::default();
    title_bar.style = TitleBarStyle::Hidden;
    title_bar.height = Some(px(TITLE_BAR_HEIGHT));
    let mut attributes = WindowAttributes::default();
    attributes.title = Some("zpack".to_owned());
    attributes.title_bar = Some(title_bar);
    attributes.min_size = Some(Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))));
    // macOS 的红绿灯不直接关窗（关窗的处理在根组件里：藏起来）
    if cfg!(target_os = "macos") {
        attributes.close_on_press = Some(false);
    }
    attributes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// theme.json 解析得出 zpack 的配色：浅色深色各一套，正文字体是内嵌的家族。
    #[test]
    fn theme_parses_with_the_embedded_font_families() {
        // 一条都不少：theme.json 里读不出来的值（写错的 CSS、自引用的变量）会被静默丢掉
        let (theme, ignored) =
            nsh_base::Theme::from_json_lenient(THEME_JSON).expect("theme.json 能解析");
        assert!(ignored.is_empty(), "theme.json 有读不出来的值: {ignored:?}");
        assert_eq!(theme.primary.light.to_hex(), "#376DB5");
        assert_eq!(theme.primary.dark.to_hex(), "#5B9BD5");
        assert_eq!(theme.sidebar.light.to_hex(), "#ECEFF3");
        assert_eq!(theme.sidebar.dark.to_hex(), "#1B2230");
        for name in colors::ZPACK_TOKENS {
            assert!(theme.color(name).is_some(), "theme.json 缺令牌 {name}");
        }
        assert_eq!(theme.font_sans.as_deref(), Some(assets::FACES[0].family));
        assert_eq!(theme.font_mono.as_deref(), Some(assets::MONO));
    }

    /// nsh.json 的窗口设置与代码里的常量是同一组数：打包出来的应用第一帧就是对的。
    /// 清单只有一份、按 macOS 写（标题栏 52）；别的平台的标题栏高度由代码在第一帧之后落上去
    #[test]
    fn manifest_window_matches_the_constants() {
        let manifest: serde_json::Value =
            serde_json::from_str(MANIFEST_JSON).expect("nsh.json 能解析");
        let window = &manifest["window"];
        assert_eq!(manifest["id"], APP_ID);
        assert_eq!(window["defaultSize"]["width"], DEFAULT_SIZE.0 as u32);
        assert_eq!(window["defaultSize"]["height"], DEFAULT_SIZE.1 as u32);
        assert_eq!(window["minSize"]["width"], MIN_SIZE.0 as u32);
        assert_eq!(window["minSize"]["height"], MIN_SIZE.1 as u32);
        assert_eq!(window["titleBar"]["style"], "hidden");
        assert_eq!(window["titleBar"]["height"], TITLE_BAR_HEIGHT_MACOS as u32);
    }

    /// 主窗口的属性：藏掉系统标题栏、自绘一条按平台的高度、最小尺寸钉住
    #[test]
    fn window_attributes_follow_the_platform() {
        let attributes = window_attributes();
        let title_bar = attributes.title_bar.expect("有标题栏设置");
        assert!(matches!(title_bar.style, TitleBarStyle::Hidden));
        assert_eq!(title_bar.height, Some(px(TITLE_BAR_HEIGHT)));
        assert_eq!(
            attributes.min_size,
            Some(Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))))
        );
        // 只有 macOS 把红绿灯改成「藏窗口」
        assert_eq!(
            attributes.close_on_press,
            cfg!(target_os = "macos").then_some(false)
        );
    }
}
