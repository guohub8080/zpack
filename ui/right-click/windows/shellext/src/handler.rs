//! `IShellExtInit` / `IContextMenu` / `IContextMenu2` / `IContextMenu3`：资源管理器调用的全部入口。
//!
//! 时序：`Initialize`（取选中路径）→ `QueryContextMenu`（放一级项 `zpack ▸`，此时就调 `zpack suggest` 灌好推荐，
//! 失败退回降级四项；返回值 = 动作数 + 1，向资源管理器声明用掉的命令编号）→ 子菜单展开时
//! `HandleMenuMsg2(WM_INITMENUPOPUP)` 只在仍是降级菜单时补拉一次 → 点了 `InvokeCommand`
//! （写任务文件、拉起宿主）。每个方法都兜住 panic：这里一崩，资源管理器跟着崩。
//!
//! 大选区的两段式（Win7+ 系统行为，MSDN「Creating Shell Extension Handlers」）：**出菜单时资源管理器最多只给 16 项**
//! （所有剪贴板格式都截到 16），用户点了某一项后才用**完整选区**重新 `Initialize` 再 `InvokeCommand`（中间不一定再走
//! `QueryContextMenu`，对象也可能是新的）。所以出菜单时把「当时的路径 → 推荐计划」记进 [`MENU_MEMORY`]，点击时按完整
//! 选区重建动作表，点到的仍是菜单上显示的那个动作。
//! 排查菜单问题：设环境变量 `ZPACK_EXPLORER_MENU_LOG=<文件>` 后重启资源管理器，看 [`crate::diag`] 写的时间线。

use std::collections::VecDeque;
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

use zpack_explorer_core::menu::{build_fallback_menu, build_menu, flatten_actions, MenuAction, MENU_ROOT_TITLE};
use zpack_explorer_core::suggest::{fetch_plan, SuggestPlan, SUGGEST_TIMEOUT};

use crate::data_object::selected_paths;
use crate::dispatch::{HostLauncher, JobDispatch};
use crate::menu_builder::{fill_popup, insert_root_item_with_icon};
use crate::{catch_panic, object_created, object_released};

/// 推荐计划的替身（测试里换掉引擎）：返回 `None` 等同引擎失败
pub type SuggestOverride = Arc<dyn Fn(&[String]) -> Option<SuggestPlan> + Send + Sync>;

/// 菜单记忆最多留几份（只记最近几次右键）
const MENU_MEMORY_CAPACITY: usize = 8;

/// 右键菜单对象的构造参数
pub struct ContextMenuConfig {
    /// `zpack` 引擎路径；`None` 时按登记信息定位（测试里可直接指定）
    pub engine: Option<PathBuf>,
    /// 点击后的派发器（测试里换成记录器）
    pub dispatch: Arc<dyn JobDispatch>,
    /// 推荐计划的替身；`None` 时真的去调引擎
    pub suggest: Option<SuggestOverride>,
}

impl Default for ContextMenuConfig {
    fn default() -> ContextMenuConfig {
        ContextMenuConfig {
            engine: None,
            dispatch: Arc::new(HostLauncher),
            suggest: None,
        }
    }
}

/// 一次出菜单的记录：当时给的路径（大选区时只是前 16 条）与据此拿到的推荐计划
#[derive(Clone)]
struct MenuRecord {
    shown_paths: Vec<String>,
    plan: Option<SuggestPlan>,
}

/// 最近几次出菜单的记录（进程级：点击时资源管理器可能拿的是新对象，状态不在这个对象里）
static MENU_MEMORY: Mutex<VecDeque<MenuRecord>> = Mutex::new(VecDeque::new());

/// 记一次菜单；只留最近 [`MENU_MEMORY_CAPACITY`] 份
fn remember_menu(paths: &[String], plan: Option<SuggestPlan>) {
    let Ok(mut memory) = MENU_MEMORY.lock() else {
        return;
    };
    if memory.len() >= MENU_MEMORY_CAPACITY {
        memory.pop_front();
    }
    memory.push_back(MenuRecord { shown_paths: paths.to_vec(), plan });
}

/// 找回出菜单时的计划：某次记录的路径正好是当前（完整）选区的前缀，就是它
fn recall_plan(paths: &[String]) -> Option<SuggestPlan> {
    let memory = MENU_MEMORY.lock().ok()?;
    memory
        .iter()
        .rev()
        .find(|record| !record.shown_paths.is_empty() && paths.starts_with(&record.shown_paths[..]))
        .and_then(|record| record.plan.clone())
}

/// 一次右键的全部状态（资源管理器只在一个线程上调这个对象，加锁只为把可变性装起来）
#[derive(Default)]
struct HandlerState {
    /// 当前选区（`Initialize` 时取；点击时资源管理器会再调一次，给的是完整选区）
    paths: Vec<String>,
    /// `zpack ▸` 的子菜单句柄（只用来比对，不负责销毁：插入成功后归父菜单所有）
    popup: Option<HMENU>,
    /// 资源管理器给的命令编号区间
    id_cmd_first: u32,
    id_cmd_last: u32,
    /// `QueryContextMenu` 已向资源管理器声明的动作数：之后刷新子菜单绝不能超过它
    /// （返回值 = 这个数 + 1，多出的编号会分给别的外壳扩展，超了就串号）
    id_capacity: usize,
    /// 命令偏移 `n + 1` 对应的动作
    actions: Vec<MenuAction>,
    /// `actions` 是按几条路径拼的：与当前 `paths.len()` 不一致说明选区变了（大选区点击时给全了），得重建
    action_paths_len: usize,
    /// 出菜单时拿到的推荐计划（`None` = 降级菜单）
    plan: Option<SuggestPlan>,
    /// 子菜单是否已是推荐菜单（是的话展开时不再调引擎）
    populated: bool,
}

impl HandlerState {
    /// 命令偏移 `offset` 对应的动作；选区变了就先按当前选区重建动作表
    fn action_at(&mut self, offset: usize) -> Option<MenuAction> {
        if self.action_paths_len != self.paths.len() {
            let plan = self.plan.clone().or_else(|| recall_plan(&self.paths));
            self.rebuild(plan);
        }
        self.actions.get(offset.checked_sub(1)?).cloned()
    }

    /// 按 `plan` 与当前选区重拼动作表（`None` = 降级四项）
    fn rebuild(&mut self, plan: Option<SuggestPlan>) {
        let entries = build_menu(plan.as_ref(), &self.paths);
        self.actions = flatten_actions(&entries).into_iter().cloned().collect();
        self.action_paths_len = self.paths.len();
        self.plan = plan;
    }
}

/// 右键菜单对象
#[implement(IContextMenu, IContextMenu2, IContextMenu3, IShellExtInit)]
pub struct ContextMenuHandler {
    engine: Option<PathBuf>,
    dispatch: Arc<dyn JobDispatch>,
    /// 推荐计划的替身；`None` 时真的去调引擎
    suggest: Option<SuggestOverride>,
    state: Mutex<HandlerState>,
}

impl ContextMenuHandler {
    pub fn new(config: ContextMenuConfig) -> ContextMenuHandler {
        object_created();
        crate::diag::log("new: 创建菜单对象");
        ContextMenuHandler {
            engine: config.engine,
            dispatch: config.dispatch,
            suggest: config.suggest,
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
        if crate::diag::is_enabled() {
            let formats = data_object.map(crate::data_object::describe_formats).unwrap_or_default();
            crate::diag::log(&format!(
                "initialize: data={} paths={} formats={:?}",
                data_object.is_some(),
                paths.len(),
                formats
            ));
        }
        let mut state = self.lock_state();
        state.paths = paths;
        // 旧的动作表是按上一批路径拼的，不能留给下一次点击
        state.actions.clear();
        state.action_paths_len = usize::MAX;
        state.populated = false;
        Ok(())
    }

    /// 一级项 `zpack ▸`。返回值按 Win32 规范是「已分配的最大命令偏移 + 1」（高字 0 = 成功）：
    /// 根项占偏移 0，`N` 个动作占 `1..=N`，所以返回 `N + 1`——多报会把编号浪费掉，少报则别的外壳扩展
    /// （7-Zip / Git / VS Code…）会拿到与我们重叠的编号，点击串号。
    ///
    /// 子菜单在这里就灌好推荐。原设想是懒加载（展开时才调 `suggest`），2026-12-28 本机实测：
    /// **鼠标悬停**展开时资源管理器会把 `WM_INITMENUPOPUP` 转发到 `HandleMenuMsg2`，**键盘**（右箭头）展开时不转发——
    /// 只靠懒加载，键盘用户看到的永远是降级四项。所以 `suggest` 改在此时同步调（explorer 进程内实测 130–150 ms），
    /// 失败或超时退回降级四项；`on_init_menu_popup` 只在降级时补拉一次，已是推荐菜单就不碰（免得悬停再卡一次）。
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
        state.id_capacity = 0;
        state.populated = false;
        let skipped = flags & (CMF_DEFAULTONLY | CMF_NOVERBS | CMF_VERBSONLY) != 0;
        if skipped || state.paths.is_empty() || id_cmd_last <= id_cmd_first {
            return success(0);
        }
        let Ok(popup) = (unsafe { CreatePopupMenu() }) else {
            return E_FAIL;
        };
        let (plan, live) = self.suggest_plan(&state.paths);
        let entries = build_menu(plan.as_ref(), &state.paths);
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
            "query: popup={:?} first={id_cmd_first} last={id_cmd_last} paths={} actions={} live={live} truncated_to_fallback={}",
            popup.0, state.paths.len(), filled.actions.len(), filled.truncated_to_fallback
        ));
        state.popup = Some(popup);
        state.id_cmd_first = id_cmd_first;
        state.id_cmd_last = id_cmd_last;
        state.id_capacity = filled.actions.len();
        state.actions = filled.actions;
        state.action_paths_len = state.paths.len();
        state.plan = plan.clone();
        // 编号不够被截成降级菜单时不算「已是推荐」：展开时还可以再试
        state.populated = live && !filled.truncated_to_fallback;
        remember_menu(&state.paths, plan);
        success(state.id_capacity as u32 + 1)
    }

    /// 问推荐计划：`(计划, 是否拿到了真推荐)`；引擎缺失 / 失败 / 超时一律 `(None, false)` 即降级四项
    fn suggest_plan(&self, paths: &[String]) -> (Option<SuggestPlan>, bool) {
        if let Some(suggest) = &self.suggest {
            return match suggest(paths) {
                Some(plan) => (Some(plan), true),
                None => (None, false),
            };
        }
        let Some(engine) = self.engine.clone().or_else(crate::locate::engine_path_cached) else {
            crate::diag::log(&format!("suggest: 引擎缺失（{} 条路径）", paths.len()));
            return (None, false);
        };
        let started = std::time::Instant::now();
        match fetch_plan(&engine, paths, SUGGEST_TIMEOUT) {
            Ok(plan) => {
                crate::diag::log(&format!(
                    "suggest: 成功 primary={} more={} 耗时 {}ms",
                    plan.primary.len(),
                    plan.more.len(),
                    started.elapsed().as_millis()
                ));
                (Some(plan), true)
            }
            Err(error) => {
                crate::diag::log(&format!(
                    "suggest: 失败 {error} 耗时 {}ms engine={}",
                    started.elapsed().as_millis(),
                    engine.display()
                ));
                (None, false)
            }
        }
    }

    /// 子菜单展开：系统若转发了 `WM_INITMENUPOPUP`——已是推荐菜单就不动；仍是降级菜单才再拉一次推荐补上。
    /// 补拉出的动作数不得超出 `QueryContextMenu` 已声明的编号范围，超了宁可保留降级菜单。
    pub fn on_init_menu_popup(&self, popup: HMENU) {
        let mut state = self.lock_state();
        crate::diag::log(&format!(
            "init_popup: popup={:?} expected={:?} populated={} paths={}",
            popup.0, state.popup.map(|p| p.0), state.populated, state.paths.len()
        ));
        if state.populated || state.popup != Some(popup) || state.paths.is_empty() {
            return;
        }
        let (plan, live) = self.suggest_plan(&state.paths);
        if !live {
            return;
        }
        let Some(plan) = plan else {
            return;
        };
        let entries = build_menu(Some(&plan), &state.paths);
        if flatten_actions(&entries).len() > state.id_capacity {
            crate::diag::log(&format!(
                "init_popup: 推荐有 {} 个动作，超出已声明的 {} 个编号，保留降级菜单",
                flatten_actions(&entries).len(),
                state.id_capacity
            ));
            return;
        }
        let fallback = build_fallback_menu(&state.paths);
        let filled = fill_popup(popup, &entries, &state.paths, state.id_cmd_first, state.id_cmd_last)
            .or_else(|_| fill_popup(popup, &fallback, &state.paths, state.id_cmd_first, state.id_cmd_last));
        match filled {
            Ok(filled) => {
                state.actions = filled.actions;
                state.action_paths_len = state.paths.len();
                state.plan = Some(plan);
                state.populated = true;
                remember_menu(&state.paths, state.plan.clone());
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
            let mut state = self.lock_state();
            let rebuilt = state.action_paths_len != state.paths.len();
            let action = state.action_at(verb_offset).ok_or(E_INVALIDARG)?;
            crate::diag::log(&format!(
                "invoke: offset={verb_offset} title={} paths={} rebuilt={rebuilt}",
                action.title,
                state.paths.len()
            ));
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
        let mut state = self.lock_state();
        let action = state
            .action_at(verb_offset)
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

/// `QueryContextMenu` 的成功返回值：按规范是「已分配的最大命令偏移 + 1」（高字 0 = 成功）
fn success(largest_offset_plus_one: u32) -> HRESULT {
    HRESULT(largest_offset_plus_one as i32)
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
