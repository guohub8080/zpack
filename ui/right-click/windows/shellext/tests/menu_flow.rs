//! 端到端走一遍资源管理器会走的路：`DllGetClassObject` → `IClassFactory::CreateInstance` →
//! `IShellExtInit::Initialize` → `IContextMenu::QueryContextMenu` → 展开子菜单 → `InvokeCommand`。
//! 全部经真实 COM 接口指针（vtable、QueryInterface 都是真的），只有 `IDataObject` 与派发器是假的。

use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{HRESULT, Interface, IUnknown, Result};
use windows::Win32::Foundation::{E_FAIL, LPARAM, LRESULT, S_FALSE, WPARAM};
use windows::Win32::System::Com::{IClassFactory, IDataObject};
use windows::Win32::UI::Shell::{
    CMINVOKECOMMANDINFO, IContextMenu, IContextMenu2, IContextMenu3, IShellExtInit, CMF_DEFAULTONLY, GCS_HELPTEXTW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, HMENU, WM_INITMENUPOPUP};
use zpack_explorer_core::menu::{JobMode, MenuAction};
use zpack_explorer_core::suggest::{SuggestAction, SuggestPlan};
use zpack_explorer_shellext::data_object::SingleFormatDataObject;
use zpack_explorer_shellext::dispatch::JobDispatch;
use zpack_explorer_shellext::handler::{ContextMenuConfig, ContextMenuHandler, SuggestOverride};
use zpack_explorer_shellext::menu_builder::{
    all_command_ids, read_item_bitmap, read_item_ids, read_item_texts, sub_menu_at,
};
use windows::Win32::Graphics::Gdi::{GetObjectW, BITMAP};

#[path = "zip_bytes.rs"]
mod zip_bytes;

/// 资源管理器通常给的编号区间
const ID_CMD_FIRST: u32 = 1;
const ID_CMD_LAST: u32 = 0x7FFF;

/// 「打包为」三个字 + NUL（容量截断测试用）
const TRUNCATED_HELP_TEXT: [u16; 4] = [0x6253, 0x5305, 0x4E3A, 0];

/// 本机上肯定不存在的引擎路径
const MISSING_ENGINE: &str = r"Z:\definitely\missing\zpack.exe";

/// 降级四项的文字
const FALLBACK_TEXTS: [&str; 4] = ["压缩为 ZIP", "压缩为 TAR.GZ", "", "在 zpack 万能入口打开…"];

/// 降级菜单里的可点动作数（压缩为 ZIP、压缩为 TAR.GZ、在 zpack 万能入口打开…）
const FALLBACK_ACTIONS: usize = 3;

/// 派发器的错误通道是纯文本（会原样弹给用户看）
type StringResult = std::result::Result<(), String>;

#[derive(Default)]
struct RecordingDispatch {
    calls: Mutex<Vec<(MenuAction, Vec<String>)>>,
}

impl JobDispatch for RecordingDispatch {
    fn invoke(&self, action: &MenuAction, paths: &[String]) -> StringResult {
        self.calls.lock().unwrap().push((action.clone(), paths.to_vec()));
        Ok(())
    }
}

/// 一次右键的全套：父菜单、COM 接口、派发记录器
struct Fixture {
    unknown: IUnknown,
    dispatch: Arc<RecordingDispatch>,
    parent: HMENU,
    added: HRESULT,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.parent);
        }
    }
}

/// 经 `DllGetClassObject` 造对象，走 `Initialize` + `QueryContextMenu`
fn open_menu(paths: &[String], engine: Option<PathBuf>, flags: u32, id_cmd_first: u32, id_cmd_last: u32) -> Fixture {
    let dispatch = Arc::new(RecordingDispatch::default());
    let unknown: IUnknown =
        ContextMenuHandler::new(ContextMenuConfig { engine, dispatch: dispatch.clone(), suggest: None }).into();
    let init: IShellExtInit = unknown.cast().expect("应支持 IShellExtInit");
    let menu: IContextMenu = unknown.cast().expect("应支持 IContextMenu");
    let data: IDataObject = SingleFormatDataObject::with_hdrop(paths).into();
    unsafe { init.Initialize(None, &data, None) }.expect("Initialize");
    let parent = unsafe { CreatePopupMenu() }.expect("建父菜单");
    let added = unsafe { menu.QueryContextMenu(parent, 0, id_cmd_first, id_cmd_last, flags) };
    Fixture { unknown, dispatch, parent, added }
}

fn open_menu_with_usual_ids(paths: &[String], engine: Option<PathBuf>) -> Fixture {
    open_menu(paths, engine, 0, ID_CMD_FIRST, ID_CMD_LAST)
}

/// 用推荐替身代替引擎出菜单：每次调推荐弹出 `queue` 的下一项（`None` = 引擎失败），返回调用计数器
fn open_menu_with_suggest(paths: &[String], queue: Vec<Option<SuggestPlan>>) -> (Fixture, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let remaining = Arc::new(Mutex::new(VecDeque::from(queue)));
    let suggest: SuggestOverride = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_paths: &[String]| {
            calls.fetch_add(1, Ordering::SeqCst);
            remaining.lock().unwrap().pop_front().unwrap_or(None)
        })
    };
    let dispatch = Arc::new(RecordingDispatch::default());
    let unknown: IUnknown =
        ContextMenuHandler::new(ContextMenuConfig { engine: None, dispatch: dispatch.clone(), suggest: Some(suggest) })
            .into();
    let init: IShellExtInit = unknown.cast().expect("应支持 IShellExtInit");
    let menu: IContextMenu = unknown.cast().expect("应支持 IContextMenu");
    let data: IDataObject = SingleFormatDataObject::with_hdrop(paths).into();
    unsafe { init.Initialize(None, &data, None) }.expect("Initialize");
    let parent = unsafe { CreatePopupMenu() }.expect("建父菜单");
    let added = unsafe { menu.QueryContextMenu(parent, 0, ID_CMD_FIRST, ID_CMD_LAST, 0) };
    (Fixture { unknown, dispatch, parent, added }, calls)
}

fn suggest_action(page_id: &str, title: &str, mode: &str) -> SuggestAction {
    SuggestAction {
        page_id: page_id.to_owned(),
        title: title.to_owned(),
        description: String::new(),
        badge: None,
        hash_mode: None,
        mode: mode.to_owned(),
        cli_args: (mode == "direct").then(|| vec!["stub".to_owned()]),
    }
}

fn plan(
    kind_label: &str,
    primary: Vec<SuggestAction>,
    more: Vec<SuggestAction>,
    universal: Vec<SuggestAction>,
) -> SuggestPlan {
    SuggestPlan { kind_label: kind_label.to_owned(), headline: String::new(), items: Vec::new(), primary, more, universal }
}

/// 单个 zip 的典型推荐：4 个主推荐（含「解压归档」）+ 1 个同类工具 + 2 个通用操作
fn zip_plan() -> SuggestPlan {
    plan(
        "ZIP 压缩归档",
        vec![
            suggest_action("extract", "解压归档", "direct"),
            suggest_action("archive", "归档浏览", "gui"),
            suggest_action("hash", "文件哈希", "direct"),
            suggest_action("encrypt", "加密归档", "gui"),
        ],
        vec![suggest_action("video-split", "视频分割", "gui")],
        vec![suggest_action("compress", "压缩打包", "direct"), suggest_action("file-meta", "文件时间属性", "gui")],
    )
}

/// 菜单里所有命令编号从根项之后连续编下去，且 `QueryContextMenu` 的返回值 = 最大偏移 + 1；返回这些编号
fn assert_declared_ids(fixture: &Fixture) -> Vec<u32> {
    let ids = all_command_ids(popup_of(fixture.parent), ID_CMD_FIRST);
    let expected: Vec<u32> = (1..=ids.len() as u32).map(|offset| ID_CMD_FIRST + offset).collect();
    assert_eq!(ids, expected, "编号应从根项之后按显示顺序连续编下去");
    let largest_offset_plus_one = ids.len() as i32 + 1;
    assert_eq!(fixture.added, HRESULT(largest_offset_plus_one), "QueryContextMenu 须返回最大偏移 + 1");
    ids
}

fn popup_of(parent: HMENU) -> HMENU {
    sub_menu_at(parent, 0)
}

/// 模拟资源管理器展开 `zpack ▸`：`IContextMenu3::HandleMenuMsg2(WM_INITMENUPOPUP)`
fn expand(fixture: &Fixture, popup: HMENU) {
    let menu3: IContextMenu3 = fixture.unknown.cast().expect("应支持 IContextMenu3");
    let mut message_result = LRESULT(-1);
    unsafe { menu3.HandleMenuMsg2(WM_INITMENUPOPUP, WPARAM(popup.0 as usize), LPARAM(0), Some(&mut message_result)) }
        .expect("HandleMenuMsg2");
    assert_eq!(message_result, LRESULT(0));
}

/// 旧式通道：`IContextMenu2::HandleMenuMsg`
fn expand_legacy(fixture: &Fixture, popup: HMENU) {
    let menu2: IContextMenu2 = fixture.unknown.cast().expect("应支持 IContextMenu2");
    unsafe { menu2.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(popup.0 as usize), LPARAM(0)) }.expect("HandleMenuMsg");
}

fn click_with_verb(fixture: &Fixture, verb: *const u8) -> Result<()> {
    let menu: IContextMenu = fixture.unknown.cast().expect("应支持 IContextMenu");
    let info = CMINVOKECOMMANDINFO {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
        lpVerb: windows::core::PCSTR(verb),
        ..Default::default()
    };
    unsafe { menu.InvokeCommand(&info) }
}

/// 模拟点击命令偏移 `offset`
fn click(fixture: &Fixture, offset: usize) -> Result<()> {
    click_with_verb(fixture, offset as *const u8)
}

fn calls_of(fixture: &Fixture) -> Vec<(MenuAction, Vec<String>)> {
    fixture.dispatch.calls.lock().unwrap().clone()
}

fn help_text_of(fixture: &Fixture, offset: usize, capacity: usize) -> Vec<u16> {
    let menu: IContextMenu = fixture.unknown.cast().expect("应支持 IContextMenu");
    let mut buffer = vec![0u16; capacity];
    unsafe {
        menu.GetCommandString(
            offset,
            GCS_HELPTEXTW,
            None,
            windows::core::PSTR(buffer.as_mut_ptr() as *mut u8),
            capacity as u32,
        )
    }
    .expect("帮助文字");
    buffer
}

fn utf16_to_string(units: &[u16]) -> String {
    String::from_utf16_lossy(units).trim_end_matches('\0').to_owned()
}

fn texts_of(popup: HMENU) -> Vec<String> {
    read_item_texts(popup)
}

#[test]
fn class_factory_hands_out_every_shell_interface() {
    let mut slot: *mut c_void = std::ptr::null_mut();
    // SAFETY: 传的是本 crate 的 CLSID 与合法的输出槽位
    let status = unsafe {
        zpack_explorer_shellext::dll_get_class_object(&zpack_explorer_shellext::clsid(), &IClassFactory::IID, &mut slot)
    };
    assert_eq!(status, HRESULT(0));
    assert!(!slot.is_null());
    // SAFETY: 上面刚拿到的 IClassFactory*
    let factory: IClassFactory = unsafe { Interface::from_raw(slot) };
    let handler: IUnknown = unsafe { factory.CreateInstance(None) }.expect("造对象");
    assert!(handler.cast::<IContextMenu>().is_ok());
    assert!(handler.cast::<IContextMenu2>().is_ok());
    assert!(handler.cast::<IContextMenu3>().is_ok());
    assert!(handler.cast::<IShellExtInit>().is_ok());
    assert!(handler.cast::<IDataObject>().is_err(), "没实现的接口要拒绝");
}

#[test]
fn live_object_count_tracks_instances_and_the_dll_never_unloads() {
    let before = zpack_explorer_shellext::live_objects();
    {
        let _unknown: IUnknown = ContextMenuHandler::new(ContextMenuConfig::default()).into();
        assert_eq!(zpack_explorer_shellext::live_objects(), before + 1);
        assert_eq!(zpack_explorer_shellext::dll_can_unload_now(), S_FALSE);
    }
    assert_eq!(zpack_explorer_shellext::live_objects(), before);
    assert_eq!(zpack_explorer_shellext::dll_can_unload_now(), S_FALSE);
}

#[test]
fn root_item_is_zpack_with_fallback_submenu_when_engine_is_missing() {
    let fixture = open_menu_with_usual_ids(&[r"C:\photos\照片.jpg".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    assert_eq!(read_item_texts(fixture.parent), vec!["zpack".to_owned()]);
    assert_eq!(texts_of(popup_of(fixture.parent)), FALLBACK_TEXTS.map(str::to_owned).to_vec());
    // 少报返回值，别的外壳扩展（7-Zip / Git / VS Code）会拿到与我们重叠的编号
    assert_eq!(fixture.added, HRESULT(FALLBACK_ACTIONS as i32 + 1), "降级菜单 3 个动作 → 返回 4");
    assert_eq!(assert_declared_ids(&fixture), vec![ID_CMD_FIRST + 1, ID_CMD_FIRST + 2, ID_CMD_FIRST + 3]);
}

#[test]
fn live_menu_declares_every_action_including_more_tools() {
    let (fixture, calls) = open_menu_with_suggest(&[r"C:\a.zip".to_owned()], vec![Some(zip_plan())]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // 动作数 = 主推荐 4 + 补的「测试归档」1 + 更多工具 1 + 通用 2 + 「压缩为 TAR.GZ」1 + 万能入口 1
    let ids = assert_declared_ids(&fixture);
    assert_eq!(ids.len(), 10);
    assert_eq!(fixture.added, HRESULT(11));
    assert_eq!(ids.last().unwrap(), &(ID_CMD_FIRST + 10));
}

#[test]
fn expanding_a_live_menu_leaves_it_alone_and_does_not_call_the_engine_again() {
    let other = plan("别的类型", vec![suggest_action("x", "别的工具", "gui")], vec![], vec![]);
    let (fixture, calls) = open_menu_with_suggest(&[r"C:\a.zip".to_owned()], vec![Some(zip_plan()), Some(other)]);
    let before = texts_of(popup_of(fixture.parent));
    assert!(before.iter().any(|text| text == "解压归档"), "{before:?}");
    expand(&fixture, popup_of(fixture.parent));
    expand_legacy(&fixture, popup_of(fixture.parent));
    assert_eq!(calls.load(Ordering::SeqCst), 1, "已是推荐菜单，展开不该再调引擎（鼠标悬停会多卡一次）");
    assert_eq!(texts_of(popup_of(fixture.parent)), before, "展开不该重建菜单");
    click(&fixture, 1).expect("点「解压归档」");
    assert_eq!(calls_of(&fixture)[0].0.title, "解压归档");
}

#[test]
fn a_refresh_that_would_exceed_the_declared_ids_keeps_the_fallback_menu() {
    // 出菜单时引擎失败（降级，只声明了 3 个编号）；展开时引擎好了却给出 10 个动作——不能换，换了编号就串到别家
    let (fixture, calls) = open_menu_with_suggest(&[r"C:\a.zip".to_owned()], vec![None, Some(zip_plan())]);
    assert_eq!(fixture.added, HRESULT(FALLBACK_ACTIONS as i32 + 1));
    expand(&fixture, popup_of(fixture.parent));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "降级菜单展开时该再试一次");
    assert_eq!(texts_of(popup_of(fixture.parent)), FALLBACK_TEXTS.map(str::to_owned).to_vec());
    assert_eq!(assert_declared_ids(&fixture).len(), FALLBACK_ACTIONS);
}

#[test]
fn a_refresh_that_fits_replaces_the_fallback_menu() {
    // 动作数 = 主推荐 1 + 「压缩为 TAR.GZ」1 + 万能入口 1 = 3，恰好不超过已声明的 3 个
    let small = plan("文本文档", vec![suggest_action("compress", "压缩打包", "direct")], vec![], vec![]);
    let (fixture, _) = open_menu_with_suggest(&[r"C:\a.txt".to_owned()], vec![None, Some(small)]);
    assert_eq!(fixture.added, HRESULT(FALLBACK_ACTIONS as i32 + 1));
    expand(&fixture, popup_of(fixture.parent));
    let texts = texts_of(popup_of(fixture.parent));
    assert_eq!(texts.first().unwrap(), "文本文档", "补拉成功后换成推荐菜单：{texts:?}");
    assert!(texts.iter().any(|text| text == "压缩打包"), "{texts:?}");
    assert_eq!(assert_declared_ids(&fixture).len(), FALLBACK_ACTIONS);
}

/// 资源管理器出菜单时最多只给 16 项；点击时才把**完整选区**交回来（MSDN「Creating Shell Extension Handlers」）
fn shown_and_full_paths(folder: &str, total: usize) -> (Vec<String>, Vec<String>) {
    let full: Vec<String> = (0..total).map(|idx| format!(r"C:\{folder}\f{idx:03}.bin")).collect();
    (full[..16].to_vec(), full)
}

/// 子菜单里某个文字对应的命令偏移（编号减去 `ID_CMD_FIRST`）
fn offset_of(fixture: &Fixture, text: &str) -> usize {
    let popup = popup_of(fixture.parent);
    let position = texts_of(popup).iter().position(|item| item == text).unwrap_or_else(|| panic!("菜单里没有 {text}"));
    (read_item_ids(popup)[position] - ID_CMD_FIRST) as usize
}

fn reinitialize(unknown: &IUnknown, paths: &[String]) {
    let init: IShellExtInit = unknown.cast().expect("应支持 IShellExtInit");
    let data: IDataObject = SingleFormatDataObject::with_hdrop(paths).into();
    unsafe { init.Initialize(None, &data, None) }.expect("第二次 Initialize");
}

#[test]
fn clicking_on_a_large_selection_rebuilds_the_action_for_the_full_list() {
    // 同一个对象：出菜单时 16 条 → 点击前被重新 Initialize 成完整 40 条 → 直接 InvokeCommand（不再 QueryContextMenu）
    let (shown, full) = shown_and_full_paths("big", 40);
    let pack = plan("混合文件", vec![suggest_action("compress", "压缩打包", "direct")], vec![], vec![]);
    let (fixture, calls) = open_menu_with_suggest(&shown, vec![Some(pack)]);
    let offset = offset_of(&fixture, "压缩打包");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    reinitialize(&fixture.unknown, &full);
    click(&fixture, offset).expect("点「压缩打包」");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "点击不该再调引擎");
    let calls = calls_of(&fixture);
    assert_eq!(calls[0].0.title, "压缩打包", "点到的还是菜单上显示的那个动作");
    assert_eq!(calls[0].1.len(), 40, "动作要带完整选区，不能只有出菜单时的 16 条");
}

#[test]
fn a_fresh_object_invoked_with_the_full_selection_clicks_the_action_that_was_shown() {
    // 资源管理器也可能拿新对象：Initialize(完整选区) → InvokeCommand，中间没有 QueryContextMenu。
    // 得靠进程级的菜单记忆找回出菜单时的计划，否则偏移 1 会被当成降级菜单的「压缩为 ZIP」
    let (shown, full) = shown_and_full_paths("many", 40);
    let (fixture, _) = open_menu_with_suggest(&shown, vec![Some(zip_plan())]);
    // 16 项时菜单里没有「测试归档」（它只补在单归档场景）：解压归档 → 归档浏览… → 文件哈希
    let offset = offset_of(&fixture, "文件哈希");
    assert_eq!(offset, 3);
    drop(fixture);

    let dispatch = Arc::new(RecordingDispatch::default());
    let unknown: IUnknown =
        ContextMenuHandler::new(ContextMenuConfig { engine: None, dispatch: dispatch.clone(), suggest: None }).into();
    reinitialize(&unknown, &full);
    let menu: IContextMenu = unknown.cast().expect("应支持 IContextMenu");
    let info = CMINVOKECOMMANDINFO {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
        lpVerb: windows::core::PCSTR(offset as *const u8),
        ..Default::default()
    };
    unsafe { menu.InvokeCommand(&info) }.expect("点「文件哈希」");
    let calls = dispatch.calls.lock().unwrap();
    assert_eq!(calls[0].0.title, "文件哈希", "点到的应是菜单上显示的第 3 个动作，不是降级菜单里的项");
    assert_eq!(calls[0].1.len(), 40);
}

#[test]
fn default_only_or_empty_selection_adds_nothing() {
    let paths = vec![r"C:\photos\照片.jpg".to_owned()];
    let default_only = open_menu(&paths, Some(PathBuf::from(MISSING_ENGINE)), CMF_DEFAULTONLY, ID_CMD_FIRST, ID_CMD_LAST);
    assert_eq!(default_only.added, HRESULT(0));
    assert!(read_item_texts(default_only.parent).is_empty());
    let empty = open_menu_with_usual_ids(&[], Some(PathBuf::from(MISSING_ENGINE)));
    assert_eq!(empty.added, HRESULT(0));
    assert!(read_item_texts(empty.parent).is_empty());
}

#[test]
fn click_maps_command_offset_to_action_and_paths() {
    let paths = vec![r"C:\photos\照片.jpg".to_owned(), r"C:\photos\b.png".to_owned()];
    let fixture = open_menu_with_usual_ids(&paths, Some(PathBuf::from(MISSING_ENGINE)));
    click(&fixture, 1).expect("点「压缩为 ZIP」");
    click(&fixture, 0).expect("点根项不算命令");
    let calls = calls_of(&fixture);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.title, "压缩为 ZIP");
    assert_eq!(calls[0].0.mode, JobMode::Direct);
    assert_eq!(
        calls[0].0.cli_args.as_deref(),
        Some(&["compress".to_owned(), paths[0].clone(), paths[1].clone()][..])
    );
    assert_eq!(calls[0].1, paths);
    assert!(click(&fixture, 5).is_err(), "越界的偏移要报错");
    assert_eq!(calls_of(&fixture).len(), 1);
}

#[test]
fn string_verbs_and_null_info_are_rejected() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    click_with_verb(&fixture, c"open".as_ptr() as *const u8).expect_err("字符串动词不是我们的");
    let menu: IContextMenu = fixture.unknown.cast().unwrap();
    assert!(unsafe { menu.InvokeCommand(std::ptr::null()) }.is_err());
    assert!(calls_of(&fixture).is_empty());
}

#[test]
fn expanding_with_missing_engine_keeps_fallback_menu_on_both_channels() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.zip".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    assert_eq!(fixture.added, HRESULT(FALLBACK_ACTIONS as i32 + 1));
    expand(&fixture, popup_of(fixture.parent));
    assert_eq!(texts_of(popup_of(fixture.parent)), FALLBACK_TEXTS.map(str::to_owned).to_vec());
    expand_legacy(&fixture, popup_of(fixture.parent));
    assert_eq!(texts_of(popup_of(fixture.parent)).len(), 4);
}

#[test]
fn expanding_a_foreign_popup_is_ignored() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.zip".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    let foreign = unsafe { CreatePopupMenu() }.expect("别的处理器的子菜单");
    expand(&fixture, foreign);
    unsafe {
        let _ = DestroyMenu(foreign);
    }
    assert_eq!(texts_of(popup_of(fixture.parent)).len(), 4);
}

#[test]
fn get_command_string_returns_description_as_help_text() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    assert_eq!(utf16_to_string(&help_text_of(&fixture, 1, 128)), "打包为 ZIP 归档");
    assert_eq!(utf16_to_string(&help_text_of(&fixture, 3, 128)), "", "万能入口没有描述");
    assert_eq!(help_text_of(&fixture, 1, TRUNCATED_HELP_TEXT.len()), TRUNCATED_HELP_TEXT.to_vec());
}

#[test]
fn action_items_get_sequential_ids_after_the_root() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    let ids = read_item_ids(popup_of(fixture.parent));
    assert_eq!(ids, vec![ID_CMD_FIRST + 1, ID_CMD_FIRST + 2, 0, ID_CMD_FIRST + 3]);
}

#[test]
fn tiny_command_id_space_hides_the_menu_instead_of_reusing_ids() {
    let fixture = open_menu(&[r"C:\a.txt".to_owned()], Some(PathBuf::from(MISSING_ENGINE)), 0, 1, 2);
    assert_eq!(fixture.added, E_FAIL);
    assert!(read_item_texts(fixture.parent).is_empty());
}

#[test]
fn inherent_methods_report_bad_input_as_errors() {
    let handler = ContextMenuHandler::new(ContextMenuConfig::default());
    assert!(handler.invoke_command(5).is_err());
    assert!(handler.command_string(3, GCS_HELPTEXTW, windows::core::PSTR::null(), 0).is_err());
}

#[test]
fn real_engine_suggestions_are_ready_at_query_context_menu() {
    let Some(engine) = zpack_explorer_shellext::locate::engine_path_cached() else {
        eprintln!("跳过：本机没有 zpack 引擎");
        return;
    };
    let scratch = tempfile::tempdir().expect("临时目录");
    let source = scratch.path().join("hello.txt");
    std::fs::write(&source, b"hello zpack").expect("写样本");
    let archive = scratch.path().join("hello.zip");
    let status = std::process::Command::new(&engine)
        .args(["compress", &source.to_string_lossy(), "--output", &archive.to_string_lossy()])
        .status()
        .expect("跑 zpack compress");
    assert!(status.success(), "zpack compress 失败");
    let paths = vec![archive.to_string_lossy().into_owned()];
    let fixture = open_menu_with_usual_ids(&paths, Some(engine));
    // 不展开：QueryContextMenu 返回时推荐就已经在子菜单里（Win10 不转发 WM_INITMENUPOPUP）
    let texts = texts_of(popup_of(fixture.parent));
    assert!(texts.iter().any(|text| text == "解压归档"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "测试归档"), "{texts:?}");
    assert_eq!(texts.last().unwrap(), "在 zpack 万能入口打开…");
    assert_declared_ids(&fixture);
    // 命令偏移看编号，不看位置（灰头与分隔线不占编号）
    let ids = read_item_ids(popup_of(fixture.parent));
    let position = texts.iter().position(|text| text == "测试归档").unwrap();
    let offset = (ids[position] - ID_CMD_FIRST) as usize;
    assert!(offset >= 1);
    click(&fixture, offset).expect("点「测试归档」");
    let calls = calls_of(&fixture);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.cli_args.as_deref().unwrap()[0], "test");
    assert_eq!(calls[0].1, paths);
}

#[test]
fn expanding_a_real_engine_menu_leaves_it_untouched() {
    let Some(engine) = zpack_explorer_shellext::locate::engine_path_cached() else {
        return;
    };
    let scratch = tempfile::tempdir().expect("临时目录");
    let archive = scratch.path().join("x.zip");
    std::fs::write(&archive, zip_bytes::zip_bytes()).expect("写 zip");
    let fixture = open_menu_with_usual_ids(&[archive.to_string_lossy().into_owned()], Some(engine));
    let before = texts_of(popup_of(fixture.parent));
    assert!(before.iter().any(|text| text == "解压归档"), "{before:?}");
    expand(&fixture, popup_of(fixture.parent));
    let after = texts_of(popup_of(fixture.parent));
    assert_eq!(before, after, "展开刷新后菜单应一致");
    expand_legacy(&fixture, popup_of(fixture.parent));
    assert_eq!(texts_of(popup_of(fixture.parent)), after, "旧通道同理");
}

/// 根项不可点：点了也不该派发任何动作
#[test]
fn dispatch_is_not_called_for_the_root_item() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    click(&fixture, 0).expect("根项不派发");
    assert!(calls_of(&fixture).is_empty());
}

#[test]
fn root_item_carries_the_transparent_two_tone_z_icon() {
    let scratch = tempfile::tempdir().expect("临时目录");
    let file = scratch.path().join("a.txt");
    std::fs::write(&file, b"x").expect("写文件");
    let fixture = open_menu_with_usual_ids(&[file.to_string_lossy().into_owned()], Some(PathBuf::from(MISSING_ENGINE)));
    let bitmap = read_item_bitmap(fixture.parent, 0).expect("根项应带图标");
    // 位图尺寸 = 16 × DPI 缩放，至少 16
    let mut header = BITMAP { bmType: 0, bmWidth: 0, bmHeight: 0, bmWidthBytes: 0, bmPlanes: 0, bmBitsPixel: 0, bmBits: std::ptr::null_mut() };
    let got = unsafe { GetObjectW(bitmap.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut header as *mut BITMAP as *mut c_void)) };
    assert_eq!(got, std::mem::size_of::<BITMAP>() as i32, "GetObjectW 应返回 BITMAP");
    assert!(header.bmWidth >= 16 && header.bmWidth <= 64, "宽度 {}", header.bmWidth);
    assert_eq!(header.bmWidth, header.bmHeight, "图标应是正方形");
    assert_eq!(header.bmBitsPixel, 32);
}
