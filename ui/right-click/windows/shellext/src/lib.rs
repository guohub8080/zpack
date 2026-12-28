//! zpack 资源管理器右键菜单的 COM 服务器（在资源管理器进程内运行）。
//!
//! 铁律：这里一崩，资源管理器跟着崩。所以 DLL 里只做三件事——出菜单、`zpack ▸` 展开时调一次 `zpack suggest`、
//! 点击后写任务文件并拉起宿主；每个 COM 方法都兜住 panic；所有重活都在宿主进程。
//!
//! 模块：
//! - [`handler`]：`IShellExtInit` / `IContextMenu` / `IContextMenu2` / `IContextMenu3` 的实现
//! - [`menu_builder`]：把菜单条目灌进 `HMENU`
//! - [`data_object`]：从资源管理器给的 `IDataObject` 取选中路径
//! - [`dispatch`]：点击后怎么交给宿主
//! - [`locate`]：DLL 在资源管理器进程里怎么找到引擎与安装目录
//!
//! 分层铁律：不链接 `rust-core`，一切经 zpack CLI 二进制契约。

pub mod data_object;
pub mod diag;
pub mod dispatch;
pub mod handler;
pub mod locate;
pub mod icon;
pub mod menu_builder;

mod factory;

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::core::{GUID, HRESULT, Interface};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, E_FAIL, E_POINTER, S_FALSE};

/// 存活中的 COM 对象数（诊断用：`DllCanUnloadNow` 不看它，见那里的说明）
static LIVE_OBJECTS: AtomicUsize = AtomicUsize::new(0);

/// 本扩展的 CLSID（与 `SHELL_EXTENSION_CLSID` 字符串同一个值；注册表登记的是字符串，COM 比对用结构体）
const CLSID_VALUE: GUID = GUID::from_u128(0x4AA0_70E5_55C2_4C37_90E0_BAB2_437A_A1A3);

/// 本扩展的 CLSID，COM 比对用（与注册表里登记的 `SHELL_EXTENSION_CLSID` 字符串同一个值）
pub fn clsid() -> GUID {
    CLSID_VALUE
}

/// 记一笔新建的 COM 对象
pub(crate) fn object_created() {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
}

/// 记一笔释放的 COM 对象
pub(crate) fn object_released() {
    LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
}

/// 存活中的 COM 对象数
pub fn live_objects() -> usize {
    LIVE_OBJECTS.load(Ordering::Relaxed)
}

/// 跑一段可能 panic 的 COM 入口：panic 一律吞成兜底值，绝不让 panic 穿过 vtable 边界（那会直接中止宿主进程）
pub(crate) fn catch_panic<R>(fallback: R, body: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(fallback)
}

/// `DllGetClassObject` 的本体（放在 rlib 里，测试能直接调）
///
/// # Safety
/// `clsid`、`riid` 可读；`ppv` 指向可写的接口指针槽位（三者任一为空指针都只会得到 `E_POINTER`）。
pub unsafe fn dll_get_class_object(clsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    catch_panic(E_FAIL, || {
        if clsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: 上面已判空
        if unsafe { *clsid } != CLSID_VALUE {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: windows::Win32::System::Com::IClassFactory = factory::ZpackClassFactory::new().into();
        // SAFETY: 调用方保证 ppv 指向可写的接口指针槽位；query 成功时已 AddRef
        unsafe { factory.query(riid, ppv) }
    })
}

/// `DllCanUnloadNow` 的本体：一律不卸载。Rust 的线程局部存储在 DLL 被卸载后仍可能被宿主线程碰到
/// （rust-lang/rust#28594 一类问题），而这个 DLL 只有一两兆，常驻的代价远小于资源管理器偶发崩溃。
pub fn dll_can_unload_now() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use zpack_explorer_core::SHELL_EXTENSION_CLSID;

    #[test]
    fn clsid_value_matches_the_registered_string() {
        let rendered = format!(
            "{:08X}{:04X}{:04X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            CLSID_VALUE.data1,
            CLSID_VALUE.data2,
            CLSID_VALUE.data3,
            CLSID_VALUE.data4[0],
            CLSID_VALUE.data4[1],
            CLSID_VALUE.data4[2],
            CLSID_VALUE.data4[3],
            CLSID_VALUE.data4[4],
            CLSID_VALUE.data4[5],
            CLSID_VALUE.data4[6],
            CLSID_VALUE.data4[7]
        );
        let registered: String = SHELL_EXTENSION_CLSID
            .chars()
            .filter(|character| character.is_ascii_hexdigit())
            .collect();
        assert_eq!(rendered, registered.to_uppercase());
    }

    #[test]
    fn get_class_object_rejects_foreign_clsid_and_null_pointers() {
        let foreign = GUID::from_u128(1);
        let iid = GUID::zeroed();
        let mut slot: *mut c_void = std::ptr::null_mut();
        // SAFETY: 传的都是本函数里的有效地址
        unsafe {
            assert_eq!(
                dll_get_class_object(&foreign, &iid, &mut slot),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(dll_get_class_object(&CLSID_VALUE, &iid, std::ptr::null_mut()), E_POINTER);
            assert_eq!(dll_get_class_object(std::ptr::null(), &iid, &mut slot), E_POINTER);
        }
    }

    #[test]
    fn catch_panic_turns_panics_into_the_fallback() {
        assert_eq!(catch_panic(7, || panic!("boom")), 7);
        assert_eq!(catch_panic(7, || 42), 42);
    }
}
