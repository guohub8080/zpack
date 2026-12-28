//! `IShellExtInit` / `IContextMenu` / `IContextMenu2` / `IContextMenu3`：资源管理器调用的全部入口。
//!
//! 时序：`Initialize`（取选中路径）→ `QueryContextMenu`（放一级项 `zpack ▸`，子菜单先灌降级四项）→
//! 用户展开时 `HandleMenuMsg2(WM_INITMENUPOPUP)`（这时才调 `zpack suggest` 换成推荐菜单）→ 点了 `InvokeCommand`
//! （写任务文件、拉起宿主）。每个方法都兜住 panic：这里一崩，资源管理器跟着崩。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows::core::{implement, HRESULT, Ref, Result, PSTR, PWSTR};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_NOTIMPL, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Registry::HKEY;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMINVOKECOMMANDINFO, GCS_HELPTEXTW, GCS_VALIDATEW, GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu2_Impl,
    IContextMenu3, IContextMenu3_Impl, IContextMenu_Impl, IShellExtInit, IShellExtInit_Impl, CMF_DEFAULTONLY, CMF_NOVERBS,
    CMF_VERBSONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, MessageBoxW, HMENU, MB_ICONERROR, MB_OK, WM_INITMENUPOPUP,
};

use zpack_explorer_core::menu::{build_fallback_menu, build_menu, MenuAction, MENU_ROOT_TITLE};
use zpack_explorer_core::suggest::{fetch_plan, SUGGEST_TIMEOUT};

use crate::data_object::selected_paths;
use crate::dispatch::{HostLauncher, JobDispatch};
use crate::menu_builder::{fill_popup, insert_root_item};
use crate::{catch_panic, object_created, object_released};

/// 右键菜单对象的构造参数
pub struct ContextMenuConfig {
    /// `zpack` 引擎路径；`None` 时按登记信息定位（测试里可直接指定）
    pub engine: Option<PathBuf>,
    /// 点击后的派发器（测试里换成记录器）
    pub dispatch: Arc<dyn JobDispatch>,
}

impl Default for ContextMenuConfig {
    fn default() -> ContextMenuConfig {
        ContextMenuConfig {
            engine: None,
            dispatch: Arc::new(HostLauncher),
        }
    }
}

/// 一次右键的全部状态（资源管理器只在一个线程上调这个对象，加锁只为把可变性装起来）
#[derive(Default)]
struct HandlerState {
    /// 选中路径（`Initialize` 时取）
    paths: Vec<String>,
    /// `zpack ▸` 的子菜单句柄（只用来比对，不负责销毁：插入成功后归父菜单所有）
    popup: Option<HMENU>,
    /// 资源管理器给的命令编号区间
    id_cmd_first: u32,
    id_cmd_last: u32,
    /// 命令偏移 `n + 1` 对应的动作
    actions: Vec<MenuAction>,
    /// 子菜单是否已换成推荐菜单
    populated: bool,
}

/// 右键菜单对象
#[implement(IContextMenu, IContextMenu2, IContextMenu3, IShellExtInit)]
pub struct ContextMenuHandler {
    engine: Option<PathBuf>,
    dispatch: Arc<dyn JobDispatch>,
    state: Mutex<HandlerState>,
}

impl ContextMenuHandler {
    pub fn new(config: ContextMenuConfig) -> ContextMenuHandler {
        object_created();
        ContextMenuHandler {
            engine: config.engine,
            dispatch: config.dispatch,
            state: Mutex::new(HandlerState::default()),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, HandlerState> {
        // 锁中毒也不该让右键菜单跟着死：接着用里面的状态
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 取选中路径；一个都取不到时菜单不出现
    pub fn initialize(&self, data_object: Option<&IDataObject>) -> Result<()> {
        let paths = data_object.map(selected_paths).unwrap_or_default();
        self.lock_state().paths = paths;
        Ok(())
    }

    /// 一级项 `zpack ▸`；返回值是加了几项（高字 0 = 成功）
    pub fn query_context_menu(
        &self,
        hmenu: HMENU,
        index_menu: u32,
        id_cmd_first: u32,
        id_cmd_last: u32,
        flags: u32,
    ) -> HRESULT {
        let mut state = self.lock_state();
        state.popup = None;
        state.actions.clear();
        state.populated = false;
        let skipped = flags & (CMF_DEFAULTONLY | CMF_NOVERBS | CMF_VERBSONLY) != 0;
        if skipped || state.paths.is_empty() || id_cmd_last <= id_cmd_first {
            return success(0);
        }
        let Ok(popup) = (unsafe { CreatePopupMenu() }) else {
            return E_FAIL;
        };
        // 先灌降级四项：宿主不转发 WM_INITMENUPOPUP 时子菜单照样能用
        let filled = match fill_popup(popup, &build_fallback_menu(&state.paths), &state.paths, id_cmd_first, id_cmd_last) {
            Ok(filled) => filled,
            Err(_) => {
                unsafe {
                    let _ = DestroyMenu(popup);
                }
                return E_FAIL;
            }
        };
        if let Err(error) = insert_root_item(hmenu, index_menu, MENU_ROOT_TITLE, id_cmd_first, popup) {
            unsafe {
                let _ = DestroyMenu(popup);
            }
            return error.into();
        }
        state.popup = Some(popup);
        state.id_cmd_first = id_cmd_first;
        state.id_cmd_last = id_cmd_last;
        state.actions = filled.actions;
        success(1)
    }

    /// 子菜单展开：这时才调 `zpack suggest`（普通右键不碰引擎）
    pub fn on_init_menu_popup(&self, popup: HMENU) {
        let mut state = self.lock_state();
        if state.populated || state.popup != Some(popup) {
            return;
        }
        let Some(engine) = self.engine.clone().or_else(crate::locate::engine_path_cached) else {
            // 引擎缺失：保持降级项
            return;
        };
        let Ok(plan) = fetch_plan(&engine, &state.paths, SUGGEST_TIMEOUT) else {
            return;
        };
        let entries = build_menu(Some(&plan), &state.paths);
        let filled = fill_popup(popup, &entries, &state.paths, state.id_cmd_first, state.id_cmd_last)
            .or_else(|_| fill_popup(popup, &build_fallback_menu(&state.paths), &state.paths, state.id_cmd_first, state.id_cmd_last));
        match filled {
            Ok(filled) => {
                state.actions = filled.actions;
                state.populated = true;
            }
            Err(_) => {
                state.actions.clear();
            }
        }
    }

    /// 命令偏移 → 动作 → 派发；偏移 0 是根项，点了也不算命令
    pub fn invoke_command(&self, verb_offset: usize) -> Result<()> {
        if verb_offset == 0 {
            return Ok(());
        }
        let (action, paths) = {
            let state = self.lock_state();
            let action = state
                .actions
                .get(verb_offset.checked_sub(1).ok_or(E_INVALIDARG)?)
                .cloned()
                .ok_or(E_INVALIDARG)?;
            (action, state.paths.clone())
        };
        if paths.is_empty() {
            return Err(E_INVALIDARG.into());
        }
        match self.dispatch.invoke(&action, &paths) {
            Ok(()) => Ok(()),
            Err(message) => {
                report_failure(&message);
                Err(E_FAIL.into())
            }
        }
    }

    /// 状态栏提示文字与动词名（宽字符版；ANSI 版不提供，菜单文字本来就是中文）
    pub fn command_string(&self, verb_offset: usize, utype: u32, buffer: PSTR, capacity: u32) -> Result<()> {
        if buffer.is_null() || capacity == 0 {
            return Err(E_INVALIDARG.into());
        }
        let state = self.lock_state();
        let action = state
            .actions
            .get(verb_offset.checked_sub(1).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
        match utype {
            GCS_HELPTEXTW => write_utf16(buffer, capacity, &action.description),
            GCS_VERBW => write_utf16(buffer, capacity, &format!("zpack{verb_offset}")),
            GCS_VALIDATEW => Ok(()),
            _ => Err(E_NOTIMPL.into()),
        }
    }
}

impl Drop for ContextMenuHandler {
    fn drop(&mut self) {
        object_released();
    }
}

// COM 接口方法的签名由 vtable 定死（裸指针入参），没法改成 `unsafe fn`
#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IShellExtInit_Impl for ContextMenuHandler_Impl {
    fn Initialize(&self, _pidlfolder: *const ITEMIDLIST, pdtobj: Ref<IDataObject>, _hkeyprogid: HKEY) -> Result<()> {
        catch_panic(Err(E_FAIL.into()), || self.initialize(pdtobj.as_ref()))
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IContextMenu_Impl for ContextMenuHandler_Impl {
    fn QueryContextMenu(
        &self,
        hmenu: HMENU,
        indexmenu: u32,
        idcmdfirst: u32,
        idcmdlast: u32,
        uflags: u32,
    ) -> HRESULT {
        catch_panic(E_FAIL, || self.query_context_menu(hmenu, indexmenu, idcmdfirst, idcmdlast, uflags))
    }

    fn InvokeCommand(&self, pici: *const CMINVOKECOMMANDINFO) -> Result<()> {
        catch_panic(Err(E_FAIL.into()), || {
            if pici.is_null() {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: 调用方保证 pici 有效
            let info = unsafe { &*pici };
            // 命令偏移经 MAKEINTRESOURCE 传：偏移 0 就是个空指针（根项，点了也不算命令）
            let verb = if info.lpVerb.is_null() {
                0
            } else {
                info.lpVerb.as_ptr() as usize
            };
            if verb >> 16 != 0 {
                // 高字非零是字符串动词（如 "open"），不是我们的
                return Err(E_FAIL.into());
            }
            self.invoke_command(verb & 0xFFFF)
        })
    }

    fn GetCommandString(&self, idcmd: usize, utype: u32, _preserved: *const u32, pszname: PSTR, cchmax: u32) -> Result<()> {
        catch_panic(Err(E_FAIL.into()), || self.command_string(idcmd, utype, pszname, cchmax))
    }
}

impl IContextMenu2_Impl for ContextMenuHandler_Impl {
    fn HandleMenuMsg(&self, umsg: u32, wparam: WPARAM, _lparam: LPARAM) -> Result<()> {
        catch_panic(Err(E_FAIL.into()), || {
            if umsg == WM_INITMENUPOPUP {
                self.on_init_menu_popup(HMENU(wparam.0 as *mut std::ffi::c_void));
            }
            Ok(())
        })
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IContextMenu3_Impl for ContextMenuHandler_Impl {
    fn HandleMenuMsg2(&self, umsg: u32, wparam: WPARAM, _lparam: LPARAM, plresult: *mut LRESULT) -> Result<()> {
        catch_panic(Err(E_FAIL.into()), || {
            if umsg == WM_INITMENUPOPUP {
                self.on_init_menu_popup(HMENU(wparam.0 as *mut std::ffi::c_void));
            }
            if !plresult.is_null() {
                // SAFETY: 调用方保证 plresult 可写
                unsafe { *plresult = LRESULT(0) };
            }
            Ok(())
        })
    }
}

/// `QueryContextMenu` 的成功返回值：低字是加了几项
fn success(added: u32) -> HRESULT {
    HRESULT(added as i32)
}

fn report_failure(message: &str) {
    let mut text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(None, PWSTR(text.as_mut_ptr()), windows::core::w!("zpack 右键菜单"), MB_OK | MB_ICONERROR);
    }
}

fn write_utf16(buffer: PSTR, capacity: u32, text: &str) -> Result<()> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let max_chars = (capacity as usize).saturating_sub(1).min(units.len());
    // SAFETY: 调用方保证 buffer 有 capacity 个字符可写
    unsafe {
        std::ptr::copy_nonoverlapping(units.as_ptr(), buffer.0 as *mut u16, max_chars);
        *(buffer.0 as *mut u16).add(max_chars) = 0;
    }
    Ok(())
}

