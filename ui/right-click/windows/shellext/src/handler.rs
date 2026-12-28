//! `IShellExtInit` / `IContextMenu` / `IContextMenu2` / `IContextMenu3`：资源管理器调用的全部入口。
//!
//! 时序：`Initialize`（取选中路径）→ `QueryContextMenu`（放一级项 `zpack ▸`，此时就调 `zpack suggest` 灌好推荐，
//! 失败退回降级四项）→ 用户鼠标展开时 `HandleMenuMsg2(WM_INITMENUPOPUP)` 再刷新一次 → 点了 `InvokeCommand`
//! （写任务文件、拉起宿主）。每个方法都兜住 panic：这里一崩，资源管理器跟着崩。
//! 排查菜单问题：设环境变量 `ZPACK_EXPLORER_MENU_LOG=<文件>` 后重启资源管理器，看 [`crate::diag`] 写的时间线。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows::core::{implement, HRESULT, Ref, Result, PSTR, PWSTR};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_NOTIMPL, HWND, LPARAM, LRESULT, WPARAM};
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

use zpack_explorer_core::menu::{build_fallback_menu, build_menu, MenuAction, MenuEntry, MENU_ROOT_TITLE};
use zpack_explorer_core::suggest::{fetch_plan, SUGGEST_TIMEOUT};

use crate::data_object::selected_paths;
use crate::dispatch::{HostLauncher, JobDispatch};
use crate::menu_builder::{fill_popup, insert_root_item_with_icon};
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
        crate::diag::log("new: 创建菜单对象");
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
        crate::diag::log(&format!("initialize: data={} paths={:?}", data_object.is_some(), paths));
        self.lock_state().paths = paths;
        Ok(())
    }

    /// 一级项 `zpack ▸`；返回值是加了几项（高字 0 = 成功）
    ///
    /// 子菜单在这里就灌好推荐。原设想是懒加载（展开时才调 `suggest`），2026-12-28 本机实测：
    /// **鼠标悬停**展开时资源管理器会把 `WM_INITMENUPOPUP` 转发到 `HandleMenuMsg2`，**键盘**（右箭头）展开时不转发——
    /// 只靠懒加载，键盘用户看到的永远是降级四项。所以 `suggest` 改在此时同步调（explorer 进程内实测 130–150 ms），
    /// 失败或超时退回降级四项；`on_init_menu_popup` 保留为刷新通道，鼠标展开时再拉一次拿最新状态。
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
        let entries = self.suggested_entries(&state);
        let filled = match fill_popup(popup, &entries, &state.paths, id_cmd_first, id_cmd_last) {
            Ok(filled) => filled,
            Err(_) => {
                unsafe {
                    let _ = DestroyMenu(popup);
                }
                return E_FAIL;
            }
        };
        // 图标：WIC 失败就没有，菜单照出
        let icon = crate::icon::menu_icon(HWND::default());
        if let Err(error) = insert_root_item_with_icon(hmenu, index_menu, MENU_ROOT_TITLE, id_cmd_first, popup, icon) {
            unsafe {
                let _ = DestroyMenu(popup);
            }
            return error.into();
        }
        crate::diag::log(&format!(
             "query: popup={:?} first={id_cmd_first} last={id_cmd_last} paths={} truncated_to_fallback={}",
            popup.0, state.paths.len(), filled.truncated_to_fallback
        ));
        state.popup = Some(popup);
        state.id_cmd_first = id_cmd_first;
        state.id_cmd_last = id_cmd_last;
        state.actions = filled.actions;
        success(1)
    }

    /// 引擎给的推荐菜单；引擎缺失 / 失败 / 超时一律退回降级四项
    fn suggested_entries(&self, state: &MutexGuard<'_, HandlerState>) -> Vec<MenuEntry> {
        let Some(engine) = self.engine.clone().or_else(crate::locate::engine_path_cached) else {
            crate::diag::log(&format!("suggest: 引擎缺失（{} 条路径）", state.paths.len()));
            return build_fallback_menu(&state.paths);
        };
        let started = std::time::Instant::now();
        match fetch_plan(&engine, &state.paths, SUGGEST_TIMEOUT) {
            Ok(plan) => {
                crate::diag::log(&format!(
                    "suggest: 成功 primary={} more={} 耗时 {}ms",
                    plan.primary.len(), plan.more.len(), started.elapsed().as_millis()
                ));
                build_menu(Some(&plan), &state.paths)
            }
            Err(error) => {
                crate::diag::log(&format!("suggest: 失败 {error} 耗时 {}ms engine={}", started.elapsed().as_millis(), engine.display()));
                build_fallback_menu(&state.paths)
            }
        }
    }

    /// 子菜单展开：系统若转发了 `WM_INITMENUPOPUP` 就再拉一次推荐（刷新）；没转发也无妨，`QueryContextMenu` 已灌好
    pub fn on_init_menu_popup(&self, popup: HMENU) {
        let mut state = self.lock_state();
        crate::diag::log(&format!(
            "init_popup: popup={:?} expected={:?} paths={}",
            popup.0, state.popup.map(|p| p.0), state.paths.len()
        ));
        if state.popup != Some(popup) || state.paths.is_empty() {
            return;
        }
        let entries = self.suggested_entries(&state);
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
        crate::diag::log("drop: 菜单对象销毁");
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
        crate::diag::log(&format!("HandleMenuMsg umsg={umsg:#x}"));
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
            crate::diag::log(&format!("HandleMenuMsg2 umsg={umsg:#x} wparam={:#x} lparam={:#x}", wparam.0, _lparam.0));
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

