//! 加载**已构建**的 DLL，只经导出函数 `DllGetClassObject` 造对象、对真实文件出菜单。
//! 与 `menu_flow.rs` 的区别：那边在测试进程里直接造 COM 对象；这边证明「要交给资源管理器的那份文件」
//! 本身能载入、导出齐全、能干活，不必重启资源管理器就能验证换版。
//!
//! DLL 位置：环境变量 `ZPACK_EXPLORER_MENU_DLL` 点名，否则取工作区 `target/release/zpack_explorer_menu.dll`。

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::core::{GUID, HRESULT, IUnknown, Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{FARPROC, FreeLibrary, HMODULE, LPARAM, LRESULT, S_FALSE, S_OK, WPARAM};
use windows::Win32::System::Com::{IClassFactory, IDataObject};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::{IContextMenu, IContextMenu3, IShellExtInit};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, HMENU, WM_INITMENUPOPUP};

use zpack_explorer_shellext::data_object::SingleFormatDataObject;
use zpack_explorer_shellext::menu_builder::{read_item_texts, sub_menu_at};

/// 导出函数签名照 `shellext-dll/src/lib.rs`
type DllGetClassObjectFn = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
type DllCanUnloadNowFn = unsafe extern "system" fn() -> HRESULT;

/// 资源管理器通常给的编号区间
const ID_CMD_FIRST: u32 = 1;
const ID_CMD_LAST: u32 = 0x7FFF;

/// 降级四项的文字
const FALLBACK_TEXTS: [&str; 4] = ["压缩为 ZIP", "压缩为 TAR.GZ", "", "在 zpack 万能入口打开…"];

/// 与注册表里登记的一致
const ZPACK_CLSID: GUID = GUID::from_u128(0x4AA0_70E5_55C2_4C37_90E0_BAB2_437A_A1A3);

/// 已载入的 DLL 及其导出函数
struct LoadedDll {
    module: HMODULE,
    get_class_object: DllGetClassObjectFn,
    can_unload_now: DllCanUnloadNowFn,
}

/// 要验证的 DLL：环境变量点名，否则是工作区刚构建出来的那份（`shellext/../target/release`）
fn dll_path() -> PathBuf {
    match std::env::var_os("ZPACK_EXPLORER_MENU_DLL") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("shellext 应在 workspace 目录下")
            .join("target")
            .join("release")
            .join("zpack_explorer_menu.dll"),
    }
}

/// `LoadLibrary` 并取两个导出函数
fn load_dll(path: &Path) -> LoadedDll {
    let units: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 只是载入 DLL 并查导出；DLL 的 DllMain 无副作用；两个导出函数的签名与 shellext-dll/src/lib.rs 一致
    unsafe {
        let module = LoadLibraryW(PCWSTR(units.as_ptr())).unwrap_or_else(|error| panic!("LoadLibrary {} 失败：{error}", path.display()));
        // GetProcAddress 返回固定的 FARPROC = Option<fn() -> isize>，转成导出函数的真实签名
        let get_class_object: FARPROC = GetProcAddress(module, PCSTR(c"DllGetClassObject".as_ptr().cast()));
        assert!(get_class_object.is_some(), "DLL 没有导出 DllGetClassObject");
        let can_unload_now: FARPROC = GetProcAddress(module, PCSTR(c"DllCanUnloadNow".as_ptr().cast()));
        assert!(can_unload_now.is_some(), "DLL 没有导出 DllCanUnloadNow");
        LoadedDll {
            module,
            get_class_object: std::mem::transmute::<unsafe extern "system" fn() -> isize, DllGetClassObjectFn>(get_class_object.unwrap()),
            can_unload_now: std::mem::transmute::<unsafe extern "system" fn() -> isize, DllCanUnloadNowFn>(can_unload_now.unwrap()),
        }
    }
}

impl Drop for LoadedDll {
    fn drop(&mut self) {
        // SAFETY: module 由 LoadLibrary 取得
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

/// 一次右键的全套：接口、父菜单
struct Fixture {
    unknown: IUnknown,
    parent: HMENU,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // SAFETY: parent 由 CreatePopupMenu 建立
        unsafe {
            let _ = DestroyMenu(self.parent);
        }
    }
}

/// 经导出函数造对象，走 `Initialize` + `QueryContextMenu`
fn open_menu(dll: &LoadedDll, paths: &[String]) -> Fixture {
    let mut factory_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: 导出函数按 COM 约定写 factory_ptr
    let hr = unsafe { (dll.get_class_object)(&ZPACK_CLSID, &IClassFactory::IID, &mut factory_ptr) };
    assert_eq!(hr, S_OK, "DllGetClassObject 应认可我们的 CLSID");
    // SAFETY: factory_ptr 是有效的 IClassFactory*，按 COM 规则引用计数归我们
    let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_ptr) };
    let unknown: IUnknown = unsafe { factory.CreateInstance(None) }.expect("CreateInstance");
    let init: IShellExtInit = unknown.cast().expect("应支持 IShellExtInit");
    let menu: IContextMenu = unknown.cast().expect("应支持 IContextMenu");
    let data: IDataObject = SingleFormatDataObject::with_hdrop(paths).into();
    unsafe { init.Initialize(None, &data, None) }.expect("Initialize");
    let parent = unsafe { CreatePopupMenu() }.expect("建父菜单");
    let added = unsafe { menu.QueryContextMenu(parent, 0, ID_CMD_FIRST, ID_CMD_LAST, 0) };
    assert_eq!(added, HRESULT(1), "应加进一项 zpack");
    assert_eq!(read_item_texts(parent), vec!["zpack"]);
    Fixture { unknown, parent }
}

/// 模拟资源管理器展开 `zpack ▸`
fn expand(fixture: &Fixture) -> HMENU {
    let menu3: IContextMenu3 = fixture.unknown.cast().expect("应支持 IContextMenu3");
    let popup = sub_menu_at(fixture.parent, 0);
    assert!(!popup.is_invalid(), "根项应有子菜单");
    let mut message_result = LRESULT(-1);
    unsafe { menu3.HandleMenuMsg2(WM_INITMENUPOPUP, WPARAM(popup.0 as usize), LPARAM(0), Some(&mut message_result)) }
        .expect("HandleMenuMsg2");
    assert_eq!(message_result, LRESULT(0));
    popup
}

#[test]
fn the_built_dll_loads_exports_and_never_unloads() {
    let path = dll_path();
    assert!(path.is_file(), "先跑 cargo build --release：{}", path.display());
    let dll = load_dll(&path);
    // SAFETY: 导出函数无前置条件
    assert_eq!(unsafe { (dll.can_unload_now)() }, S_FALSE, "DLL 永不主动卸载（Rust TLS 卸载风险）");
}

#[test]
fn the_built_dll_rejects_foreign_clsid() {
    let path = dll_path();
    if !path.is_file() {
        return;
    }
    let dll = load_dll(&path);
    let foreign = GUID::from_u128(1);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: ptr 是有效的出参
    assert!(unsafe { (dll.get_class_object)(&foreign, &IClassFactory::IID, &mut ptr) }.is_err());
}

#[test]
fn the_built_dll_builds_the_fallback_menu_then_live_suggestions() {
    let path = dll_path();
    if !path.is_file() {
        return;
    }
    let scratch = tempfile::tempdir().expect("临时目录");
    let archive = scratch.path().join("demo.zip");
    std::fs::write(&archive, zip_bytes()).expect("写 zip");
    let dll = load_dll(&path);
    let fixture = open_menu(&dll, &[archive.to_string_lossy().into_owned()]);
    let popup = sub_menu_at(fixture.parent, 0);
    assert_eq!(read_item_texts(popup), FALLBACK_TEXTS, "展开前是降级四项");

    let popup = expand(&fixture);
    let texts = read_item_texts(popup);
    assert!(texts.iter().any(|text| text == "解压归档"), "展开后应有「解压归档」：{texts:?}");
    assert!(texts.iter().any(|text| text == "测试归档"), "单个归档补「测试归档」：{texts:?}");
    assert!(texts.iter().any(|text| text == "更多工具"), "应有「更多工具 ▸」：{texts:?}");
    assert_eq!(texts.last().unwrap(), "在 zpack 万能入口打开…", "最后一项固定");
}

/// 一个最小合法 ZIP（local header + central directory + EOCD），内容是 `hello.txt`
fn zip_bytes() -> Vec<u8> {
    let name = b"hello.txt";
    let content = b"zpack explorer menu smoke\n";
    let crc = crc32(content);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0x04034b50u32.to_le_bytes());
    bytes.extend_from_slice(&[0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    bytes.extend_from_slice(&crc.to_le_bytes());
    bytes.extend_from_slice(&(content.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(content.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(content);
    let central_offset = bytes.len() as u32;
    bytes.extend_from_slice(&0x02014b50u32.to_le_bytes());
    bytes.extend_from_slice(&[0x14, 0x00, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    bytes.extend_from_slice(&crc.to_le_bytes());
    bytes.extend_from_slice(&(content.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(content.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&[0u8; 12]);
    bytes.extend_from_slice(name);
    let central_size = bytes.len() as u32 - central_offset;
    bytes.extend_from_slice(&0x06054b50u32.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 4]);
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&central_size.to_le_bytes());
    bytes.extend_from_slice(&central_offset.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// 标准 CRC-32
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
