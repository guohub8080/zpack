//! 解压台的画面。没选归档是空态邀请；选了 = 引导行 + 归档卡 + 体检行 + 参数区 + 主行动行。
//! 状态在 state.rs，出参计划在 plan.rs，这里只管画。

use std::path::Path;

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_longbridge::{ToastKind, toast};

use super::plan::{self, Inspect};
use super::state::ExtractState;
use crate::background::spawn_detached;
use crate::paths::{file_name, parent_dir};
use crate::settings::SettingsStore;
use crate::tasks::{self, TaskSpec};
use crate::ui::colors;
use crate::ui::entry_row::standalone_row;
use crate::ui::fields;
use crate::ui::icons::Art;
use crate::ui::parts;
use crate::ui::scale::{sp, st};

/// 归档卡的上距
const CARD_TOP: f32 = 12.0;

/// 体检行的上距
const PROBE_TOP: f32 = 10.0;

/// 参数区的上距与行间
const PARAMS_TOP: f32 = 20.0;
const PARAM_ROW_GAP: f32 = 4.0;

/// 体检结果还没回来时体检行的话
const PROBING: &str = "识别中…";

/// 密码行的两种提示：没加密 / 体检报了加密
const PASSWORD_HINT_PLAIN: &str = "仅加密归档需要";
const PASSWORD_HINT_ENCRYPTED: &str = "归档已加密";

/// context 里该有而没有时的提示
const NO_STATE: &str = "解压台的状态由根组件交下来";
const NO_SETTINGS: &str = "设置存储由根组件交下来";

/// 「浏览选择…」
const BROWSE_LABEL: &str = "浏览选择…";

/// 解压台页
pub(crate) fn page() -> impl IntoElement {
    let state = use_context::<ExtractState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    when(
        move || state.archive.with(String::is_empty),
        move || {
            parts::hero(
                "拖入压缩包开始解压",
                "自动识别格式与分卷：ZIP · 7Z · RAR · TAR 系 · ISO · CAB · WIM",
                Some(parts::browse_button(BROWSE_LABEL, move || browse(state)).into_element()),
            )
            .into_element()
        },
    )
    .otherwise(move || form(state, settings).into_element())
}

/// 弹系统的选择框挑一个压缩包
fn browse(state: ExtractState) {
    // 选择框开着的时候页面可能被换掉：选中的结果照样落进状态
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::files().title("选择压缩包")).await;
        match picked {
            Ok(Some(paths)) => state.take_paths(paths),
            Ok(None) => {}
            Err(error) => log::warn!("选择压缩包没成：{error}"),
        }
    });
}

/// 弹系统的选择框挑一个目录当解压位置
fn pick_dir(state: ExtractState) {
    // 同上：页面换了，选中的目录照样落进解压位置
    spawn_detached(async move {
        let picked = pick_paths(OpenDialog::folders().title("选择解压位置")).await;
        match picked {
            Ok(Some(paths)) => {
                if let Some(dir) = paths.into_iter().next() {
                    state.out_dir.assign(dir.to_string_lossy().into_owned());
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("选择解压位置没成：{error}"),
        }
    });
}

/// 选了归档时的整页
fn form(state: ExtractState, settings: SettingsStore) -> impl IntoElement {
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
            .child(params(state, settings))
            .child(action_row(state, settings)),
    )
}

/// 归档卡。换了归档整行重做——悬停的动画值是这一行自己的，不能留给下一档
fn archive_card(state: ExtractState) -> impl IntoElement {
    parts::card()
        .mt(sp(CARD_TOP))
        .overflow_hidden()
        .child(dynamic(move || {
            let archive = state.archive.get();
            untracked(|| archive_row(state, archive))
        }))
}

/// 归档那一行：类型图钉 + 完整路径 + 行尾的体积槽（分卷集报卷数；悬停时换成移出徽章）
fn archive_row(state: ExtractState, archive: String) -> AnyElement {
    let art = if Path::new(&archive).is_dir() {
        Art::Folder
    } else {
        Art::File
    };
    let size_label = state.sizes.label(archive.clone(), false);
    let info = state.info;
    let slot = move || {
        info.with(|inspect| inspect.as_ref().and_then(Inspect::volume_label))
            .unwrap_or_else(&size_label)
    };
    standalone_row(archive, art, slot, move || state.clear())
}

/// 体检行：格式、文件数、解压后的体积，分卷集与加密归档各加一句；体检没成不拦解压
fn probe_row(state: ExtractState) -> impl IntoElement {
    text(move || match state.info.get() {
        Some(inspect) => inspect.text(),
        None => PROBING.to_owned(),
    })
    .text_size(st(parts::BODY_SIZE))
    .text_color(colors::text_muted())
    .mt(sp(PROBE_TOP))
}

/// 参数区：解压位置、解压密码、完成后动作——开放式两列行，直接铺在内容底上
fn params(state: ExtractState, settings: SettingsStore) -> impl IntoElement {
    let default_dir = computed(move || parent_dir(&state.archive.get()));
    let password_hint = computed(move || match state.info.get() {
        Some(inspect) if inspect.is_encrypted() => PASSWORD_HINT_ENCRYPTED,
        _ => PASSWORD_HINT_PLAIN,
    });
    view()
        .mt(sp(PARAMS_TOP))
        .gap(sp(PARAM_ROW_GAP))
        // 解压位置：空着 = 智能解压到归档旁（单根直落、散装包包一层）；填了 = 解进那个目录
        .child(parts::setting_row(
            "解压位置",
            "默认为归档旁",
            fields::location_control(
                state.out_dir,
                "解压到归档旁",
                "解压位置",
                "选择解压位置",
                move || pick_dir(state),
                default_dir,
            ),
        ))
        // 解压密码常驻：引擎的体检对加密的 7z / RAR 报不出「已加密」（体检直接失败），
        // 体检失败的归档更是整行不出——加密归档在这里必须有路可走。没加密留空即可
        .child(parts::setting_row_with(
            "解压密码",
            move || password_hint.get().to_owned(),
            fields::password_field(state.password, "输入密码", "解压密码"),
        ))
        .child(parts::setting_row(
            "完成后",
            "任务成功的动作",
            fields::done_policy_select(settings),
        ))
}

/// 主行动行：取消解压（清空选档）+ 解压
fn action_row(state: ExtractState, settings: SettingsStore) -> impl IntoElement {
    parts::cta_row()
        .child(parts::cancel_button("取消解压", move || state.clear()))
        .child(parts::primary_cta(
            "解压",
            || true,
            move || extract(state, settings),
        ))
}

/// 派发解压任务并交给处理台
fn extract(state: ExtractState, settings: SettingsStore) {
    let archive = state.archive.with_untracked(String::clone);
    if archive.is_empty() {
        return;
    }
    let out_dir = state.out_dir.effective().with_untracked(String::clone);
    let password = state.password.with_untracked(String::clone);
    let dispatch = plan::dispatch(&archive, &out_dir, &password);
    let spec = TaskSpec {
        title: file_name(&archive).to_owned(),
        verb: "解压",
        args: dispatch.args,
        working_dir: dispatch.working_dir,
        folder: Some(dispatch.folder.clone()),
        product: Some(dispatch.folder),
        partial_archive: None,
        summarize: plan::summarize,
    };
    if let Err(reason) = tasks::launch(spec, settings.get().done_policy) {
        toast(reason).kind(ToastKind::Error).show();
    }
}
