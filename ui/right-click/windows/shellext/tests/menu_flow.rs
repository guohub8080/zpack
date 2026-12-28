//! 端到端走一遍资源管理器会走的路：`DllGetClassObject` → `IClassFactory::CreateInstance` →
//! `IShellExtInit::Initialize` → `IContextMenu::QueryContextMenu` → 展开子菜单 → `InvokeCommand`。
//! 全部经真实 COM 接口指针（vtable、QueryInterface 都是真的），只有 `IDataObject` 与派发器是假的。

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use windows::core::{HRESULT, Interface, IUnknown, Result};
use windows::Win32::Foundation::{E_FAIL, LPARAM, LRESULT, S_FALSE, WPARAM};
use windows::Win32::System::Com::{IClassFactory, IDataObject};
use windows::Win32::UI::Shell::{
    CMINVOKECOMMANDINFO, IContextMenu, IContextMenu2, IContextMenu3, IShellExtInit, CMF_DEFAULTONLY, GCS_HELPTEXTW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, HMENU, WM_INITMENUPOPUP};
use zpack_explorer_core::menu::{JobMode, MenuAction};
use zpack_explorer_shellext::data_object::SingleFormatDataObject;
use zpack_explorer_shellext::dispatch::JobDispatch;
use zpack_explorer_shellext::handler::{ContextMenuConfig, ContextMenuHandler};
use zpack_explorer_shellext::menu_builder::{read_item_ids, read_item_texts, sub_menu_at};

/// 资源管理器通常给的编号区间
const ID_CMD_FIRST: u32 = 1;
const ID_CMD_LAST: u32 = 0x7FFF;

/// 「打包为」三个字 + NUL（容量截断测试用）
const TRUNCATED_HELP_TEXT: [u16; 4] = [0x6253, 0x5305, 0x4E3A, 0];

/// 本机上肯定不存在的引擎路径
const MISSING_ENGINE: &str = r"Z:\definitely\missing\zpack.exe";

/// 降级四项的文字
const FALLBACK_TEXTS: [&str; 4] = ["压缩为 ZIP", "压缩为 TAR.GZ", "", "在 zpack 万能入口打开…"];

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
    let unknown: IUnknown = ContextMenuHandler::new(ContextMenuConfig { engine, dispatch: dispatch.clone() }).into();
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
fn root_item_is_zpack_with_fallback_submenu_before_expand() {
    let fixture = open_menu_with_usual_ids(&[r"C:\photos\照片.jpg".to_owned()], None);
    assert_eq!(fixture.added, HRESULT(1));
    assert_eq!(read_item_texts(fixture.parent), vec!["zpack".to_owned()]);
    assert_eq!(texts_of(popup_of(fixture.parent)), FALLBACK_TEXTS.map(str::to_owned).to_vec());
}

#[test]
fn default_only_or_empty_selection_adds_nothing() {
    let paths = vec![r"C:\photos\照片.jpg".to_owned()];
    let default_only = open_menu(&paths, None, CMF_DEFAULTONLY, ID_CMD_FIRST, ID_CMD_LAST);
    assert_eq!(default_only.added, HRESULT(0));
    assert!(read_item_texts(default_only.parent).is_empty());
    let empty = open_menu_with_usual_ids(&[], None);
    assert_eq!(empty.added, HRESULT(0));
    assert!(read_item_texts(empty.parent).is_empty());
}

#[test]
fn click_maps_command_offset_to_action_and_paths() {
    let paths = vec![r"C:\photos\照片.jpg".to_owned(), r"C:\photos\b.png".to_owned()];
    let fixture = open_menu_with_usual_ids(&paths, None);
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
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], None);
    click_with_verb(&fixture, c"open".as_ptr() as *const u8).expect_err("字符串动词不是我们的");
    let menu: IContextMenu = fixture.unknown.cast().unwrap();
    assert!(unsafe { menu.InvokeCommand(std::ptr::null()) }.is_err());
    assert!(calls_of(&fixture).is_empty());
}

#[test]
fn expanding_with_missing_engine_keeps_fallback_menu_on_both_channels() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.zip".to_owned()], Some(PathBuf::from(MISSING_ENGINE)));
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
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], None);
    assert_eq!(utf16_to_string(&help_text_of(&fixture, 1, 128)), "打包为 ZIP 归档");
    assert_eq!(utf16_to_string(&help_text_of(&fixture, 3, 128)), "", "万能入口没有描述");
    assert_eq!(help_text_of(&fixture, 1, TRUNCATED_HELP_TEXT.len()), TRUNCATED_HELP_TEXT.to_vec());
}

#[test]
fn action_items_get_sequential_ids_after_the_root() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], None);
    let ids = read_item_ids(popup_of(fixture.parent));
    assert_eq!(ids, vec![ID_CMD_FIRST + 1, ID_CMD_FIRST + 2, 0, ID_CMD_FIRST + 3]);
}

#[test]
fn tiny_command_id_space_hides_the_menu_instead_of_reusing_ids() {
    let fixture = open_menu(&[r"C:\a.txt".to_owned()], None, 0, 1, 2);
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
fn real_engine_suggest_plan_replaces_fallback_on_expand() {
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
    expand(&fixture, popup_of(fixture.parent));
    let texts = texts_of(popup_of(fixture.parent));
    assert!(texts.iter().any(|text| text == "解压归档"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "测试归档"), "{texts:?}");
    assert_eq!(texts.last().unwrap(), "在 zpack 万能入口打开…");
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

/// 根项不可点：点了也不该派发任何动作
#[test]
fn dispatch_is_not_called_for_the_root_item() {
    let fixture = open_menu_with_usual_ids(&[r"C:\a.txt".to_owned()], None);
    click(&fixture, 0).expect("根项不派发");
    assert!(calls_of(&fixture).is_empty());
}
