//! 把菜单条目灌进 Win32 的 `HMENU`：条目顺序、命令编号、子菜单的归属都在这里定。
//!
//! 命令编号规则（`InvokeCommand` 拿到的是相对 `id_cmd_first` 的偏移）：一级项 `zpack` 自己占 `id_cmd_first`（偏移 0，
//! 不可点），第 n 个可点动作占 `id_cmd_first + n`（偏移 n，含「更多工具」里的）。灰头与「更多工具」标题不可点，
//! 都沿用根项的编号。

use windows::core::{Result, PWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DeleteMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, InsertMenuItemW, HMENU,
    MENUITEMINFOW, MENU_ITEM_MASK, MF_BYPOSITION, MFS_DISABLED, MFT_SEPARATOR, MFT_STRING, MIIM_BITMAP, MIIM_FTYPE,
    MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
};

use zpack_explorer_core::menu::{build_fallback_menu, flatten_actions, MenuAction, MenuEntry, MENU_MORE_TITLE};

/// 追加到菜单末尾时传给 `InsertMenuItemW` 的位置值
const APPEND_POSITION: u32 = u32::MAX;

/// 读取菜单项文字时的缓冲上限（字符数）
const TEXT_BUFFER_CAPACITY: u32 = 512;

/// 空菜单句柄
pub const NO_MENU: HMENU = HMENU(std::ptr::null_mut());

/// 灌好后的结果：按下标对应的动作表（下标 + 1 = 命令偏移）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilledMenu {
    pub actions: Vec<MenuAction>,
    /// 编号不够时是否退回了降级菜单
    pub truncated_to_fallback: bool,
}

/// 依次发放命令编号
struct CommandIds {
    next: u32,
}

impl CommandIds {
    fn take(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }
}

/// 灌一组条目进弹出菜单；动作多到编号不够就退回降级菜单（保证「万能入口」仍在）
pub fn fill_popup(
    popup: HMENU,
    entries: &[MenuEntry],
    paths: &[String],
    id_cmd_first: u32,
    id_cmd_last: u32,
) -> Result<FilledMenu> {
    let available = id_cmd_last.saturating_sub(id_cmd_first) as usize;
    let fallback = build_fallback_menu(paths);
    let (entries, truncated_to_fallback) = if flatten_actions(entries).len() > available {
        (fallback.as_slice(), true)
    } else {
        (entries, false)
    };
    let actions: Vec<MenuAction> = flatten_actions(entries).into_iter().cloned().collect();
    if actions.len() > available {
        // 连降级菜单都放不下（资源管理器给的编号区间极小）：宁可不显示也不能发出重复编号
        return Err(E_FAIL.into());
    }
    clear_menu(popup)?;
    let mut ids = CommandIds { next: id_cmd_first + 1 };
    for entry in entries {
        insert_entry(popup, entry, &mut ids, id_cmd_first)?;
    }
    Ok(FilledMenu { actions, truncated_to_fallback })
}

/// 清空菜单：先销毁各级子菜单，再逐项删除（`DeleteMenu` 不会替我们销毁子菜单）
pub fn clear_menu(menu: HMENU) -> Result<()> {
    loop {
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        if count <= 0 {
            return Ok(());
        }
        let position = (count - 1) as u32;
        let sub_menu = sub_menu_at(menu, position);
        if !sub_menu.is_invalid() {
            unsafe { DestroyMenu(sub_menu)? };
        }
        unsafe { DeleteMenu(menu, position, MF_BYPOSITION)? };
    }
}

/// 菜单 API 会从 `dwTypeData` 多读一个 NUL，所以缓冲必须自带结尾
fn null_terminated(text: &str) -> (Vec<u16>, u32) {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let length = (units.len() - 1) as u32;
    (units, length)
}

/// 在 `menu` 的 `position` 处插入一级项「zpack ▸」，`popup` 是它展开的子菜单
pub fn insert_root_item(menu: HMENU, position: u32, title: &str, id: u32, popup: HMENU) -> Result<()> {
    insert_root_item_with_icon(menu, position, title, id, popup, None)
}

/// 同上，另带一枚 32 位位图图标（`None` 则不带图标）
pub fn insert_root_item_with_icon(
    menu: HMENU,
    position: u32,
    title: &str,
    id: u32,
    popup: HMENU,
    icon: Option<HBITMAP>,
) -> Result<()> {
    let (title_units, title_length) = null_terminated(title);
    let mut item = base_item(MIIM_FTYPE | MIIM_ID | MIIM_STRING | MIIM_SUBMENU);
    item.fType = MFT_STRING;
    item.wID = id;
    item.hSubMenu = popup;
    item.dwTypeData = PWSTR(title_units.as_ptr() as *mut u16);
    item.cch = title_length;
    if let Some(bitmap) = icon {
        item.fMask |= MIIM_BITMAP;
        item.hbmpItem = bitmap;
    }
    unsafe { InsertMenuItemW(menu, position, true, &item) }
}

/// 读出菜单当前各项的文字（分隔线与读不出的一律记作空串），供测试与自检
pub fn read_item_texts(menu: HMENU) -> Vec<String> {
    let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0);
    (0..count as u32)
        .filter_map(|position| {
            let mut info = base_item(MIIM_STRING);
            let mut buffer = vec![0u16; TEXT_BUFFER_CAPACITY as usize];
            info.dwTypeData = PWSTR(buffer.as_mut_ptr());
            info.cch = TEXT_BUFFER_CAPACITY;
            unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.ok()?;
            let text = String::from_utf16_lossy(&buffer);
            Some(text.trim_end_matches('\0').to_owned())
        })
        .collect()
}

/// 读出菜单当前各项的命令编号（分隔线与没有编号的项记作 0），供测试与自检
pub fn read_item_ids(menu: HMENU) -> Vec<u32> {
    let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0);
    (0..count as u32)
        .filter_map(|position| {
            let mut info = base_item(MIIM_ID);
            unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.ok()?;
            Some(info.wID)
        })
        .collect()
}

/// 读出菜单及其各级子菜单里所有命令的编号（跳过分隔线与沿用根项编号的灰头 / 「更多工具」标题），供测试与自检
pub fn all_command_ids(menu: HMENU, root_id: u32) -> Vec<u32> {
    let mut ids = Vec::new();
    let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0);
    for position in 0..count as u32 {
        let sub_menu = sub_menu_at(menu, position);
        if !sub_menu.is_invalid() {
            ids.extend(all_command_ids(sub_menu, root_id));
        }
        let mut info = base_item(MIIM_ID);
        let readable = unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.is_ok();
        if readable && info.wID != root_id && info.wID != 0 {
            ids.push(info.wID);
        }
    }
    ids
}

/// 读出 `position` 处的子菜单句柄；没有则返回空句柄
pub fn sub_menu_at(menu: HMENU, position: u32) -> HMENU {
    let mut info = base_item(MIIM_SUBMENU);
    unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.ok();
    info.hSubMenu
}

fn base_item(mask: MENU_ITEM_MASK) -> MENUITEMINFOW {
    MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: mask,
        ..Default::default()
    }
}

fn insert_entry(menu: HMENU, entry: &MenuEntry, ids: &mut CommandIds, root_id: u32) -> Result<()> {
    match entry {
        MenuEntry::Header(text) => append_text_item(menu, text, root_id, true),
        MenuEntry::Separator => append_separator(menu),
        MenuEntry::Action(action) => append_text_item(menu, &action.display_title, ids.take(), false),
        MenuEntry::More(children) => {
            let popup = unsafe { CreatePopupMenu()? };
            for child in children {
                insert_entry(popup, child, ids, root_id)?;
            }
            append_submenu_item(menu, MENU_MORE_TITLE, root_id, popup)
        }
    }
}

/// 末尾追加一条文字项；`disabled` 为真时灰显
fn append_text_item(menu: HMENU, text: &str, id: u32, disabled: bool) -> Result<()> {
    let (text_units, text_length) = null_terminated(text);
    let mut item = base_item(MIIM_FTYPE | MIIM_ID | MIIM_STATE | MIIM_STRING);
    item.fType = MFT_STRING;
    item.fState = if disabled { MFS_DISABLED } else { Default::default() };
    item.wID = id;
    item.dwTypeData = PWSTR(text_units.as_ptr() as *mut u16);
    item.cch = text_length;
    unsafe { InsertMenuItemW(menu, APPEND_POSITION, true, &item) }
}

/// 末尾追加一条分隔线
fn append_separator(menu: HMENU) -> Result<()> {
    let mut item = base_item(MIIM_FTYPE);
    item.fType = MFT_SEPARATOR;
    unsafe { InsertMenuItemW(menu, APPEND_POSITION, true, &item) }
}

/// 末尾追加一个带子菜单的标题项（不可点）
fn append_submenu_item(menu: HMENU, title: &str, id: u32, popup: HMENU) -> Result<()> {
    let (title_units, title_length) = null_terminated(title);
    let mut item = base_item(MIIM_FTYPE | MIIM_ID | MIIM_STRING | MIIM_SUBMENU);
    item.fType = MFT_STRING;
    item.wID = id;
    item.hSubMenu = popup;
    item.dwTypeData = PWSTR(title_units.as_ptr() as *mut u16);
    item.cch = title_length;
    unsafe { InsertMenuItemW(menu, APPEND_POSITION, true, &item) }
}

/// 读出菜单项的图标位图（`None` = 没带图标）；供测试与自检
pub fn read_item_bitmap(menu: HMENU, position: u32) -> Option<HBITMAP> {
    let mut info = base_item(MIIM_BITMAP);
    // SAFETY: menu 由调用方给出；info.dwItemData/hbmpItem 由 GetMenuItemInfoW 回填
    unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.ok()?;
    if info.hbmpItem.is_invalid() || info.hbmpItem == HBITMAP(std::ptr::null_mut()) {
        None
    } else {
        Some(info.hbmpItem)
    }
}
