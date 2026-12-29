//! 推荐计划 → 菜单条目，逐条对齐 `ui/right-click/macos/xcode/zpackSync/FinderSync.swift` 的
//! `populateSubmenu` / `populateFallbackSubmenu` / `makeActionMenuItem`。
//!
//! 子菜单自上而下：识别类型（灰头，不可点）→ 分隔线 → 主推荐（最多 `MAX_PRIMARY_VISIBLE` 项；选中恰好一个归档时在
//! 「解压归档」后补一项「测试归档」）→ 分隔线 → `更多工具 ▸`（第一组：溢出的主推荐 + 同类工具；分隔线；第二组：
//! 通用操作 + 「压缩为 TAR.GZ」）→ 分隔线 → 固定收尾的「在 zpack 万能入口打开…」。推荐计划拿不到时降级为固定四项。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::suggest::{SuggestAction, SuggestPlan};
use crate::APP_NAME;

/// 右键菜单里唯一的一级项标题
pub const MENU_ROOT_TITLE: &str = "zpack";

/// 汇总溢出项与通用操作的二级菜单标题
pub const MENU_MORE_TITLE: &str = "更多工具";

/// 主推荐直接可见的上限，超出部分收进「更多工具」（与 macOS FinderSync 一致）
pub const MAX_PRIMARY_VISIBLE: usize = 7;

/// GUI 动作标题的后缀：提示点了会打开桌面壳
pub const GUI_TITLE_SUFFIX: &str = "…";

/// 万能入口在桌面壳里的页面 ID
pub const PAGE_UNIVERSAL_ENTRY: &str = "home";

/// 归档页：「测试归档」的转交目标
pub const PAGE_ARCHIVE: &str = "archive";

/// 压缩页：压缩类动作的转交目标
pub const PAGE_COMPRESS: &str = "compress";

/// 「解压归档」动作的页面 ID：它后面要补「测试归档」
pub const PAGE_EXTRACT: &str = "extract";

/// 固定项「压缩为 TAR.GZ」输出文件的扩展名
const TAR_GZ_EXTENSION: &str = "tar.gz";

/// 任务怎么执行：`gui` 交给桌面壳页面（需交互），`direct` 直接跑 `cli_args`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobMode {
    Gui,
    Direct,
}

impl JobMode {
    /// wire 名（任务文件里的 `mode`）
    pub fn as_str(self) -> &'static str {
        match self {
            JobMode::Gui => "gui",
            JobMode::Direct => "direct",
        }
    }

    /// 与 macOS 宿主一致：不是 `"direct"` 的一律当 `gui`
    pub fn parse(wire: &str) -> JobMode {
        if wire == "direct" {
            JobMode::Direct
        } else {
            JobMode::Gui
        }
    }

    /// 是否直接执行
    pub fn is_direct(self) -> bool {
        self == JobMode::Direct
    }
}

/// 菜单上的一个可点动作
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuAction {
    pub mode: JobMode,
    /// 动作原名：进度窗标题「正在<title>…」与任务文件里的 `title`
    pub title: String,
    /// 菜单上显示的文字：GUI 动作带「…」
    pub display_title: String,
    /// 提示文字（引擎给的 `description`）
    pub description: String,
    pub page_id: String,
    pub hash_mode: Option<String>,
    /// 仅 direct 动作携带：`zpack <cli_args...>`
    pub cli_args: Option<Vec<String>>,
}

impl MenuAction {
    /// 新建动作；显示文字按模式自动带不带「…」
    pub fn new(
        mode: JobMode,
        title: &str,
        description: &str,
        page_id: &str,
        hash_mode: Option<&str>,
        cli_args: Option<Vec<String>>,
    ) -> MenuAction {
        MenuAction {
            mode,
            display_title: display_title_for(title, mode),
            title: title.to_owned(),
            description: description.to_owned(),
            page_id: page_id.to_owned(),
            hash_mode: hash_mode.map(str::to_owned),
            cli_args,
        }
    }

    /// 从引擎动作归一化：`mode` 不是 `"direct"`、或没给 `cli_args` 的，一律降为 gui（与 `makeActionMenuItem` 一致）
    pub fn from_suggest(action: &SuggestAction) -> MenuAction {
        let direct_arguments = action
            .cli_args
            .clone()
            .filter(|arguments| !arguments.is_empty());
        let mode = if action.mode == "direct" && direct_arguments.is_some() {
            JobMode::Direct
        } else {
            JobMode::Gui
        };
        MenuAction {
            mode,
            title: action.title.clone(),
            display_title: display_title_for(&action.title, mode),
            description: action.description.clone(),
            page_id: action.page_id.clone(),
            hash_mode: action.hash_mode.clone(),
            cli_args: direct_arguments.filter(|_| mode.is_direct()),
        }
    }
}

/// 显示文字：GUI 动作带「…」，直接执行的动作原样
fn display_title_for(title: &str, mode: JobMode) -> String {
    if mode.is_direct() {
        title.to_owned()
    } else {
        format!("{title}{GUI_TITLE_SUFFIX}")
    }
}

/// 子菜单条目
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// 灰头：识别类型，不可点
    Header(String),
    Separator,
    /// 可点动作
    Action(MenuAction),
    /// 「更多工具 ▸」二级菜单
    More(Vec<MenuEntry>),
}

/// 选中恰好一个归档时补在「解压归档」后的「测试归档」
fn archive_test_action(paths: &[String]) -> MenuAction {
    MenuAction::new(
        JobMode::Direct,
        "测试归档",
        "校验归档完整性",
        PAGE_ARCHIVE,
        None,
        Some(vec!["test".to_owned(), paths[0].clone()]),
    )
}

/// 固定项「压缩为 TAR.GZ」：输出到首个输入的同级 `<去扩展名>.tar.gz`
pub fn tar_gz_action(paths: &[String]) -> MenuAction {
    let mut cli_arguments = vec!["compress".to_owned()];
    cli_arguments.extend(paths.iter().cloned());
    if let Some(first_path) = paths.first() {
        cli_arguments.push("--output".to_owned());
        cli_arguments.push(tar_gz_output_path(first_path).to_string_lossy().into_owned());
    }
    MenuAction::new(
        JobMode::Direct,
        "压缩为 TAR.GZ",
        "打包为 TAR.GZ 归档",
        PAGE_COMPRESS,
        None,
        Some(cli_arguments),
    )
}

/// `<首个输入的同级>/<主干>.tar.gz`：`照片.jpg` → `照片.tar.gz`（只去掉最后一个扩展名，与 macOS 一致）；
/// 目录用整个目录名（含点的 `my.project` 不能被吃成 `my`）
fn tar_gz_output_path(first_path: &str) -> std::path::PathBuf {
    let first = Path::new(first_path);
    let stem = crate::outputs::archive_stem(first);
    // 拼的是文件名不是路径：主干可能自带点（`a.b.jpg` → `a.b`），不能用 `with_extension`
    first
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(format!("{}.{TAR_GZ_EXTENSION}", stem))
}

/// 固定收尾项「在 zpack 万能入口打开…」
pub fn open_universal_entry_action() -> MenuAction {
    let mut action = MenuAction::new(
        JobMode::Gui,
        "万能入口",
        "",
        PAGE_UNIVERSAL_ENTRY,
        None,
        None,
    );
    action.display_title = format!("在 {APP_NAME} 万能入口打开{GUI_TITLE_SUFFIX}");
    action
}

/// 降级项「压缩为 ZIP」：不指定输出，宿主按首项同级 `<去扩展名>.zip` 补上并防覆盖
fn fallback_zip_action(paths: &[String]) -> MenuAction {
    let mut cli_arguments = vec!["compress".to_owned()];
    cli_arguments.extend(paths.iter().cloned());
    MenuAction::new(
        JobMode::Direct,
        "压缩为 ZIP",
        "打包为 ZIP 归档",
        PAGE_COMPRESS,
        None,
        Some(cli_arguments),
    )
}

/// 把推荐计划变成子菜单条目；`plan` 为 `None`（引擎缺失 / 超时 / 失败）即降级菜单
pub fn build_menu(plan: Option<&SuggestPlan>, paths: &[String]) -> Vec<MenuEntry> {
    let Some(plan) = plan else {
        return build_fallback_menu(paths);
    };

    let mut entries: Vec<MenuEntry> = Vec::new();
    if !plan.kind_label.is_empty() {
        entries.push(MenuEntry::Header(plan.kind_label.clone()));
        entries.push(MenuEntry::Separator);
    }

    // 单归档场景在「解压归档」后顺手保留「测试归档」直跑项，覆盖原有全部右键能力
    let mut expanded_primary: Vec<MenuAction> = Vec::new();
    for action in &plan.primary {
        expanded_primary.push(MenuAction::from_suggest(action));
        if action.page_id == PAGE_EXTRACT && paths.len() == 1 {
            expanded_primary.push(archive_test_action(paths));
        }
    }
    let primary_visible = expanded_primary.iter().take(MAX_PRIMARY_VISIBLE).cloned();
    let primary_overflow = expanded_primary.iter().skip(MAX_PRIMARY_VISIBLE).cloned();
    entries.extend(primary_visible.map(MenuEntry::Action));

    // 「更多工具 ▸」汇总溢出主推荐 + 同类扩展工具 + 通用操作 + TAR.GZ 快捷打包
    let mut more_actions: Vec<MenuAction> = primary_overflow.collect();
    more_actions.extend(plan.more.iter().map(MenuAction::from_suggest));
    let mut universal_actions: Vec<MenuAction> =
        plan.universal.iter().map(MenuAction::from_suggest).collect();
    universal_actions.push(tar_gz_action(paths));

    let mut secondary_groups: Vec<Vec<MenuEntry>> = Vec::new();
    if !more_actions.is_empty() {
        secondary_groups.push(more_actions.into_iter().map(MenuEntry::Action).collect());
    }
    secondary_groups.push(universal_actions.into_iter().map(MenuEntry::Action).collect());
    entries.push(MenuEntry::Separator);
    let mut more_entries: Vec<MenuEntry> = Vec::new();
    for (group_idx, group) in secondary_groups.into_iter().enumerate() {
        if group_idx > 0 {
            more_entries.push(MenuEntry::Separator);
        }
        more_entries.extend(group);
    }
    entries.push(MenuEntry::More(more_entries));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Action(open_universal_entry_action()));
    entries
}

/// 降级菜单（引擎缺失 / `zpack suggest` 失败）：压缩为 ZIP → 压缩为 TAR.GZ → 分隔线 → 在 zpack 万能入口打开…
pub fn build_fallback_menu(paths: &[String]) -> Vec<MenuEntry> {
    vec![
        MenuEntry::Action(fallback_zip_action(paths)),
        MenuEntry::Action(tar_gz_action(paths)),
        MenuEntry::Separator,
        MenuEntry::Action(open_universal_entry_action()),
    ]
}

/// 按显示顺序摊平所有可点动作（含「更多工具」里的），供分配命令 ID
pub fn flatten_actions(entries: &[MenuEntry]) -> Vec<&MenuAction> {
    let mut actions = Vec::new();
    for entry in entries {
        match entry {
            MenuEntry::Action(action) => actions.push(action),
            MenuEntry::More(children) => actions.extend(flatten_actions(children)),
            MenuEntry::Header(_) | MenuEntry::Separator => {}
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggest_action(page_id: &str, title: &str, mode: &str, cli_args: Option<Vec<&str>>) -> SuggestAction {
        SuggestAction {
            page_id: page_id.to_owned(),
            title: title.to_owned(),
            description: format!("{title}的说明"),
            badge: None,
            hash_mode: None,
            mode: mode.to_owned(),
            cli_args: cli_args.map(|arguments| arguments.iter().map(|argument| argument.to_string()).collect()),
        }
    }

    fn plan_with(kind_label: &str, primary: Vec<SuggestAction>, more: Vec<SuggestAction>, universal: Vec<SuggestAction>) -> SuggestPlan {
        SuggestPlan {
            kind_label: kind_label.to_owned(),
            headline: String::new(),
            items: Vec::new(),
            primary,
            more,
            universal,
        }
    }

    fn titles(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Header(text) => format!("[{text}]"),
                MenuEntry::Separator => "---".to_owned(),
                MenuEntry::Action(action) => action.display_title.clone(),
                MenuEntry::More(children) => format!("{} ▸ {:?}", MENU_MORE_TITLE, titles(children)),
            })
            .collect()
    }

    #[test]
    fn fallback_menu_is_zip_targz_separator_and_universal_entry() {
        let paths = vec!["C:\\photos\\照片.jpg".to_owned(), "C:\\photos\\海边.png".to_owned()];
        let entries = build_menu(None, &paths);
        assert_eq!(
            titles(&entries),
            vec!["压缩为 ZIP", "压缩为 TAR.GZ", "---", "在 zpack 万能入口打开…"]
        );
        let actions = flatten_actions(&entries);
        assert_eq!(actions[0].cli_args.as_deref(), Some(&["compress".to_owned(), "C:\\photos\\照片.jpg".to_owned(), "C:\\photos\\海边.png".to_owned()][..]));
        assert_eq!(actions[1].cli_args.as_deref().unwrap().last().unwrap(), "C:\\photos\\照片.tar.gz");
        assert_eq!(actions[2].mode, JobMode::Gui);
        assert_eq!(actions[2].page_id, PAGE_UNIVERSAL_ENTRY);
        assert_eq!(actions[2].title, "万能入口");
        assert!(!entries.iter().any(|entry| matches!(entry, MenuEntry::Header(_))));
    }

    #[test]
    fn single_archive_plan_injects_test_archive_after_extract() {
        let paths = vec!["D:\\work\\demo.zip".to_owned()];
        let plan = plan_with(
            "ZIP 压缩归档",
            vec![
                suggest_action("extract", "解压归档", "direct", Some(vec!["extract", "D:\\work\\demo.zip"])),
                suggest_action("archive", "归档浏览", "gui", None),
                suggest_action("hash", "文件哈希", "direct", Some(vec!["hash", "D:\\work\\demo.zip"])),
                suggest_action("encrypt", "加密归档", "gui", None),
            ],
            vec![],
            vec![
                suggest_action("compress", "压缩打包", "direct", Some(vec!["compress"])),
                suggest_action("file-meta", "文件时间属性", "gui", None),
            ],
        );
        let entries = build_menu(Some(&plan), &paths);
        assert_eq!(
            titles(&entries),
            vec![
                "[ZIP 压缩归档]",
                "---",
                "解压归档",
                "测试归档",
                "归档浏览…",
                "文件哈希",
                "加密归档…",
                "---",
                "更多工具 ▸ [\"压缩打包\", \"文件时间属性…\", \"压缩为 TAR.GZ\"]",
                "---",
                "在 zpack 万能入口打开…",
            ]
        );
        let actions = flatten_actions(&entries);
        let test_archive = &actions[1];
        assert_eq!(test_archive.mode, JobMode::Direct);
        assert_eq!(test_archive.page_id, PAGE_ARCHIVE);
        assert_eq!(test_archive.description, "校验归档完整性");
        assert_eq!(test_archive.cli_args.as_deref(), Some(&["test".to_owned(), "D:\\work\\demo.zip".to_owned()][..]));
        let extract = &actions[0];
        assert_eq!(extract.title, "解压归档");
        assert_eq!(extract.description, "解压归档的说明");
    }

    #[test]
    fn multiple_paths_do_not_get_test_archive() {
        let paths = vec!["/work/a.zip".to_owned(), "/work/b.zip".to_owned()];
        let plan = plan_with(
            "2 个压缩归档",
            vec![suggest_action("extract", "批量解压", "direct", Some(vec!["extract"]))],
            vec![],
            vec![],
        );
        let entries = build_menu(Some(&plan), &paths);
        assert_eq!(
            titles(&entries),
            vec!["[2 个压缩归档]", "---", "批量解压", "---", "更多工具 ▸ [\"压缩为 TAR.GZ\"]", "---", "在 zpack 万能入口打开…"]
        );
    }

    #[test]
    fn primary_overflow_goes_to_more_before_plan_more_with_separator() {
        let paths = vec!["/work/video.mp4".to_owned()];
        let primary: Vec<SuggestAction> = (1..=9)
            .map(|idx| suggest_action(&format!("page-{idx}"), &format!("工具{idx}"), "gui", None))
            .collect();
        let plan = plan_with("MP4 视频", primary, vec![suggest_action("video-split", "视频分割", "gui", None)], vec![]);
        let entries = build_menu(Some(&plan), &paths);
        let MenuEntry::More(more) = &entries[10] else {
            panic!("第 11 项应是更多工具：{:?}", titles(&entries));
        };
        assert_eq!(
            titles(more),
            vec!["工具8…", "工具9…", "视频分割…", "---", "压缩为 TAR.GZ"]
        );
        assert_eq!(titles(&entries)[..9], ["[MP4 视频]", "---", "工具1…", "工具2…", "工具3…", "工具4…", "工具5…", "工具6…", "工具7…"]);
    }

    #[test]
    fn gui_suffix_only_for_gui_and_direct_without_cli_args_degrades_to_gui() {
        let direct = MenuAction::from_suggest(&suggest_action("hash", "文件哈希", "direct", Some(vec!["hash"])));
        assert_eq!(direct.display_title, "文件哈希");
        let gui = MenuAction::from_suggest(&suggest_action("archive", "归档浏览", "gui", None));
        assert_eq!(gui.display_title, "归档浏览…");
        assert_eq!(gui.cli_args, None);

        let empty_direct = MenuAction::from_suggest(&suggest_action("office-data", "表格提取", "direct", Some(vec![])));
        assert_eq!(empty_direct.mode, JobMode::Gui);
        assert_eq!(empty_direct.display_title, "表格提取…");
        assert_eq!(empty_direct.cli_args, None);

        let unknown_mode = MenuAction::from_suggest(&suggest_action("x", "未知", "weird", Some(vec!["x"])));
        assert_eq!(unknown_mode.mode, JobMode::Gui);
    }

    #[test]
    fn empty_kind_label_omits_header_and_its_separator() {
        let paths = vec!["/work/a.bin".to_owned()];
        let plan = plan_with("", vec![suggest_action("compress", "压缩打包", "direct", Some(vec!["compress"]))], vec![], vec![]);
        let entries = build_menu(Some(&plan), &paths);
        assert_eq!(titles(&entries)[0], "压缩打包");
    }

    #[test]
    fn tar_gz_output_only_strips_the_last_extension() {
        assert_eq!(tar_gz_output_path("/work/照片.jpg"), Path::new("/work/照片.tar.gz").to_path_buf());
        assert_eq!(tar_gz_output_path("/work/release.tar.gz"), Path::new("/work/release.tar.tar.gz").to_path_buf());
        assert_eq!(tar_gz_output_path("noext"), Path::new("noext.tar.gz").to_path_buf());
    }

    #[test]
    fn tar_gz_output_keeps_a_dotted_directory_name_whole() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let folder = scratch.path().join("my.project");
        std::fs::create_dir(&folder).expect("建带点的目录");
        let paths = vec![folder.to_string_lossy().into_owned()];
        let entries = build_fallback_menu(&paths);
        let actions = flatten_actions(&entries);
        assert!(actions[1].cli_args.as_deref().unwrap().last().unwrap().ends_with("my.project.tar.gz"));
        let nonexistent = folder.with_file_name("missing.project");
        assert_eq!(tar_gz_output_path(&nonexistent.to_string_lossy()), nonexistent.with_file_name("missing.tar.gz"));
    }

    #[test]
    fn job_mode_wire_names_round_trip() {
        assert_eq!(JobMode::Direct.as_str(), "direct");
        assert_eq!(JobMode::Gui.as_str(), "gui");
        assert_eq!(JobMode::parse("direct"), JobMode::Direct);
        assert_eq!(JobMode::parse("gui"), JobMode::Gui);
        assert_eq!(JobMode::parse("DIRECT"), JobMode::Gui);
        assert!(JobMode::Direct.is_direct() && !JobMode::Gui.is_direct());
    }
}
