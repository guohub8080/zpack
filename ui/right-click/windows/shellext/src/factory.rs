//! `IClassFactory`：资源管理器按 CLSID 来要 `IContextMenu` 对象。

use std::ffi::c_void;

use windows::core::{implement, Interface, Ref, Result, GUID, IUnknown};
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_POINTER};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};

use crate::handler::{ContextMenuConfig, ContextMenuHandler};
use crate::{object_created, object_released};

/// 本扩展的类工厂：每次 `CreateInstance` 造一个新的右键菜单对象
#[implement(IClassFactory)]
pub struct ZpackClassFactory;

impl ZpackClassFactory {
    pub fn new() -> ZpackClassFactory {
        object_created();
        ZpackClassFactory
    }
}

impl Drop for ZpackClassFactory {
    fn drop(&mut self) {
        object_released();
    }
}

impl IClassFactory_Impl for ZpackClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> Result<()> {
        // 不支持聚合：外壳扩展从不聚合
        if !punkouter.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if ppvobject.is_null() {
            return Err(E_POINTER.into());
        }
        let handler: IUnknown = ContextMenuHandler::new(ContextMenuConfig::default()).into();
        // SAFETY: 调用方保证 ppvobject 指向可写的接口指针槽位；query 成功时已 AddRef
        unsafe { handler.query(riid, ppvobject).ok() }
    }

    fn LockServer(&self, _flock: windows_core::BOOL) -> Result<()> {
        Ok(())
    }
}
