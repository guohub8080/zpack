//! `zpack-explorer-menu.dll`：资源管理器加载的外壳扩展壳。只做两个 COM 导出，逻辑全在 `zpack-explorer-shellext`
//! （放在 rlib 里，测试才能不经过 DLL 直接构造对象）。
//!
//! 不导出 `DllMain`、不导出 `DllRegisterServer`：注册与注销由宿主 `zpack-explorer-host.exe --register/--unregister` 做
//! （它还要负责把 DLL 与宿主复制到固定位置）。

use std::ffi::c_void;

use windows_core::{GUID, HRESULT};

/// COM 入口：按 CLSID 发类工厂
///
/// # Safety
/// 按 COM 约定调用：`rclsid`、`riid` 可读，`ppv` 指向可写的接口指针槽位。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: COM 调用方保证三个指针有效（空指针只会得到 E_POINTER）
    unsafe { zpack_explorer_shellext::dll_get_class_object(rclsid, riid, ppv) }
}

/// COM 入口：一律不卸载（原因见 `dll_can_unload_now`）
///
/// # Safety
/// 无前置条件；标 `unsafe` 只是因为 COM 导出的调用约定。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    zpack_explorer_shellext::dll_can_unload_now()
}
