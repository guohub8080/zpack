//! 从资源管理器给的 `IDataObject` 取选中路径：先看 `CF_HDROP`（文件系统对象的常规形态），再退到
//! `CFSTR_SHELLIDLIST`（库、搜索结果这类不一定带 HDROP 的视图）。
//!
//! 两条路都只读不写；读不到就返回空表，调用方据此不出菜单。

use windows::core::{implement, w, BOOL, PWSTR, Ref, Result};
use windows::Win32::Foundation::{E_NOTIMPL, DV_E_FORMATETC, S_OK};
use windows::Win32::System::Com::{
    CoTaskMemFree, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, IAdviseSink, FORMATETC, STGMEDIUM,
    DATADIR_GET, DVASPECT_CONTENT, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{GetClipboardFormatNameW, RegisterClipboardFormatW};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
use windows::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    DragQueryFileW, HDROP, IShellFolder, SHBindToParent, SHGDNF, SIGDN_FILESYSPATH, StrRetToStrW,
};

/// 取整份数据（`FORMATETC.lindex`）
const QUERY_LINDEX_WHOLE: i32 = -1;

/// `DragQueryFileW` 用它问「一共几条」
const DRAG_QUERY_COUNT: u32 = 0xFFFF_FFFF;

/// 一次读路径的缓冲上限（字符数）
const PATH_BUFFER_CAPACITY: usize = 32_768;

/// `CFSTR_SHELLIDLIST` 里最多认几项（防垃圾数据撑爆内存）
const MAX_SHELL_ID_LIST_ITEMS: usize = 10_000;

/// `DROPFILES` 头的字节数（`pFiles`）
const DROP_FILES_HEADER_SIZE: u32 = 20;

/// 取选中路径（都是完整的文件系统路径，非文件系统对象如「此电脑」会被略过）。
/// `CF_HDROP` 与 `CFSTR_SHELLIDLIST` 都问一遍，取条数多的那份：真机复验发现大选区（400 项）时两种格式
/// 给的条数会不一样（2026-12-29：HDROP 只给了 16 条），少的那份会把菜单标题算错、漏掉文件
pub fn selected_paths(data_object: &IDataObject) -> Vec<String> {
    let dropped = hdrop_paths(data_object);
    let listed = shell_id_list_paths(data_object);
    crate::diag::log(&format!("selected_paths: CF_HDROP={} 条，Shell IDList Array={} 条，取多的", dropped.len(), listed.len()));
    if listed.len() > dropped.len() {
        listed
    } else {
        dropped
    }
}

fn global_format(clipboard_format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: clipboard_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: QUERY_LINDEX_WHOLE,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// 诊断用：列出数据对象提供的剪贴板格式（编号、名字、HGLOBAL 负载的字节数），排查「大选区只拿到几条」这类问题
pub fn describe_formats(data_object: &IDataObject) -> Vec<String> {
    let Ok(enumerator) = (unsafe { data_object.EnumFormatEtc(DATADIR_GET.0 as u32) }) else {
        return Vec::new();
    };
    let mut described = Vec::new();
    loop {
        let mut batch = [FORMATETC::default(); 8];
        let mut fetched = 0u32;
        if unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let fetched = fetched as usize;
        for format in &batch[..fetched.min(batch.len())] {
            let name = format_name(format.cfFormat);
            let bytes = match unsafe { data_object.GetData(&global_format(format.cfFormat)) } {
                Ok(mut medium) => {
                    let bytes = unsafe { GlobalSize(medium.u.hGlobal) };
                    unsafe { ReleaseStgMedium(&mut medium) };
                    Some(bytes)
                }
                Err(_) => None,
            };
            described.push(format!("{}#{name}={bytes:?}", format.cfFormat));
        }
        if fetched < batch.len() {
            break;
        }
    }
    described
}

fn format_name(clipboard_format: u16) -> String {
    let mut buffer = [0u16; 128];
    let length = unsafe { GetClipboardFormatNameW(clipboard_format as u32, &mut buffer) } as usize;
    if length == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length])
}

/// `CF_HDROP` → `DROPFILES` 里的宽字符路径表
fn hdrop_paths(data_object: &IDataObject) -> Vec<String> {
    let Ok(mut medium) = (unsafe { data_object.GetData(&global_format(CF_HDROP.0)) }) else {
        return Vec::new();
    };
    // SAFETY: GetData 返回的介质按 tymed==HGLOBAL 读取
    let drop = HDROP(unsafe { medium.u.hGlobal }.0);
    let paths = read_drop_files(drop);
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

fn read_drop_files(drop: HDROP) -> Vec<String> {
    let count = unsafe { DragQueryFileW(drop, DRAG_QUERY_COUNT, None) };
    (0..count)
        .filter_map(|file_idx| {
            let mut buffer = vec![0u16; PATH_BUFFER_CAPACITY];
            let length = unsafe { DragQueryFileW(drop, file_idx, Some(&mut buffer)) } as usize;
            (length > 0 && length < buffer.len()).then(|| String::from_utf16_lossy(&buffer[..length]))
        })
        .collect()
}

/// `CFSTR_SHELLIDLIST`：把「所在文件夹 PIDL + 各项相对 PIDL」拼成绝对 PIDL，再问外壳要文件系统路径
fn shell_id_list_paths(data_object: &IDataObject) -> Vec<String> {
    let clipboard_format = unsafe { RegisterClipboardFormatW(w!("Shell IDList Array")) };
    if clipboard_format == 0 {
        return Vec::new();
    }
    let Ok(mut medium) = (unsafe { data_object.GetData(&global_format(clipboard_format as u16)) }) else {
        return Vec::new();
    };
    let paths = {
        let raw = unsafe { GlobalLock(medium.u.hGlobal) };
        if raw.is_null() {
            Vec::new()
        } else {
            let size = unsafe { GlobalSize(medium.u.hGlobal) };
            // SAFETY: GlobalLock 给出的指针在 GlobalUnlock 前有效，GlobalSize 给出它的长度
            let paths = paths_from_ida(unsafe { std::slice::from_raw_parts(raw as *const u8, size) });
            let _ = unsafe { GlobalUnlock(medium.u.hGlobal) };
            paths
        }
    };
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

/// 解析 `IDA` 结构：`cidl`，随后 `cidl + 1` 个相对偏移，`[0]` 是文件夹，其余是各项
fn paths_from_ida(bytes: &[u8]) -> Vec<String> {
    let Some((count, offsets)) = ida_offsets(bytes) else {
        return Vec::new();
    };
    let folder = slice_at(bytes, offsets[0]).unwrap_or(&[]);
    offsets[1..=count]
        .iter()
        .filter_map(|item_offset| {
            let item = slice_at(bytes, *item_offset)?;
            let absolute = combine_pidls(folder, item);
            display_path_of(&absolute)
        })
        .collect()
}

fn ida_offsets(bytes: &[u8]) -> Option<(usize, Vec<usize>)> {
    let count = read_u32(bytes, 0)? as usize;
    if count > MAX_SHELL_ID_LIST_ITEMS {
        return None;
    }
    let offsets = (0..=count)
        .map(|idx| read_u32(bytes, 4 + idx * 4).map(|value| value as usize))
        .collect::<Option<Vec<usize>>>()?;
    Some((count, offsets))
}

/// 从偏移处读到 PIDL 的终止项为止；超出缓冲就当没有
fn slice_at(bytes: &[u8], offset: usize) -> Option<&[u8]> {
    let rest = bytes.get(offset..)?;
    let (_, total) = pidl_extent(rest);
    if total == 0 || total > rest.len() {
        return None;
    }
    Some(&rest[..total])
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let raw = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// `(不含终止项的长度, 含终止项的长度)`。`SHITEMID.cb` **已含自身那 2 字节**，所以按 `cb` 步进、终止项占 2 字节；
/// 段长不足 2 或越过缓冲说明没有完整的 PIDL，返回 `(0, 0)`
fn pidl_extent(bytes: &[u8]) -> (usize, usize) {
    let mut position = 0;
    while position + 2 <= bytes.len() {
        let cb = u16::from_le_bytes([bytes[position], bytes[position + 1]]) as usize;
        if cb == 0 {
            return (position, position + 2);
        }
        if cb < 2 || position + cb > bytes.len() {
            return (0, 0);
        }
        position += cb;
    }
    (0, 0)
}

/// 把相对 PIDL 接到文件夹 PIDL 后面（即 shell32 里未公开声明的 `ILCombine`）。
/// 返回 UTF-16 码元表而不是字节表：整条 PIDL 的起始地址必须 2 字节对齐（后面各段由 shell32 自己按字节走）
fn combine_pidls(parent: &[u8], child: &[u8]) -> Vec<u16> {
    let (parent_body, _) = pidl_extent(parent);
    let mut bytes = parent[..parent_body].to_vec();
    bytes.extend_from_slice(child);
    if !bytes.ends_with(&[0, 0]) {
        bytes.extend_from_slice(&[0, 0]);
    }
    if bytes.len() % 2 == 1 {
        bytes.push(0);
    }
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()
}

/// 绝对 PIDL → 文件系统路径：绑到父文件夹，问最后一项的 `SIGDN_FILESYSPATH`
fn display_path_of(absolute: &[u16]) -> Option<String> {
    if absolute.is_empty() {
        return None;
    }
    let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: absolute 在本函数期间一直有效
    let folder: IShellFolder =
        unsafe { SHBindToParent(absolute.as_ptr() as *const ITEMIDLIST, Some(&mut last)) }.ok()?;
    let mut strret = STRRET::default();
    unsafe { folder.GetDisplayNameOf(last, SHGDNF(SIGDN_FILESYSPATH.0 as u32), &mut strret) }.ok()?;
    let mut name = PWSTR::null();
    unsafe { StrRetToStrW(&mut strret, None, &mut name) }.ok()?;
    if name.is_null() {
        return None;
    }
    // SAFETY: StrRetToStrW 保证给出以 NUL 结尾的串
    let text = unsafe { name.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
    Some(text)
}

/// 测试与自检用：造一份 `DROPFILES` 负载（宽字符路径表，双 NUL 收尾）
pub fn build_drop_files_payload(paths: &[String]) -> Vec<u8> {
    let mut payload: Vec<u8> = Vec::new();
    payload.extend_from_slice(&DROP_FILES_HEADER_SIZE.to_le_bytes());
    payload.extend_from_slice(&0i32.to_le_bytes());
    payload.extend_from_slice(&0i32.to_le_bytes());
    payload.extend_from_slice(&0i32.to_le_bytes());
    payload.extend_from_slice(&1i32.to_le_bytes());
    for path in paths {
        payload.extend(path.encode_utf16().flat_map(u16::to_le_bytes));
        payload.extend_from_slice(&0u16.to_le_bytes());
    }
    payload.extend_from_slice(&0u16.to_le_bytes());
    payload
}

/// 测试与自检用：造一份 `IDA` 负载（文件夹 PIDL + 各项相对 PIDL）
pub fn build_shell_id_list_payload(folder_pidl: &[u8], item_pidls: &[&[u8]]) -> Vec<u8> {
    let mut offsets: Vec<u32> = Vec::with_capacity(item_pidls.len() + 1);
    let mut cursor = 4 + 4 * (item_pidls.len() + 1);
    offsets.push(cursor as u32);
    cursor += pidl_with_terminator(folder_pidl).len();
    for item in item_pidls {
        offsets.push(cursor as u32);
        cursor += pidl_with_terminator(item).len();
    }
    let mut payload = Vec::with_capacity(cursor);
    payload.extend_from_slice(&(item_pidls.len() as u32).to_le_bytes());
    for offset in offsets {
        payload.extend_from_slice(&offset.to_le_bytes());
    }
    payload.extend_from_slice(&pidl_with_terminator(folder_pidl));
    for item in item_pidls {
        payload.extend_from_slice(&pidl_with_terminator(item));
    }
    payload
}

fn pidl_with_terminator(pidl: &[u8]) -> Vec<u8> {
    let (_, total) = pidl_extent(pidl);
    let mut padded = pidl[..total].to_vec();
    if total == 0 || !padded.ends_with(&[0, 0]) {
        padded.extend_from_slice(&[0, 0]);
    }
    padded
}

/// 复制一份全局内存，把负载装进 `STGMEDIUM`（之后由 `ReleaseStgMedium` 释放）
pub fn global_copy(payload: &[u8]) -> Result<STGMEDIUM> {
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, payload.len()) }?;
    let raw = unsafe { GlobalLock(handle) };
    if !raw.is_null() {
        // SAFETY: GlobalLock 给出的指针在 GlobalUnlock 前有效，长度就是分配的长度
        unsafe { std::ptr::copy_nonoverlapping(payload.as_ptr(), raw as *mut u8, payload.len()) };
        let _ = unsafe { GlobalUnlock(handle) };
    }
    let mut medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    };
    medium.u.hGlobal = handle;
    Ok(medium)
}

/// 测试用：只认一种剪贴板格式的 `IDataObject`
#[implement(IDataObject)]
pub struct SingleFormatDataObject {
    clipboard_format: u16,
    payload: Vec<u8>,
}

impl SingleFormatDataObject {
    pub fn with_hdrop(paths: &[String]) -> SingleFormatDataObject {
        SingleFormatDataObject {
            clipboard_format: CF_HDROP.0,
            payload: build_drop_files_payload(paths),
        }
    }

    pub fn with_shell_id_list(folder_pidl: &[u8], item_pidls: &[&[u8]]) -> SingleFormatDataObject {
        SingleFormatDataObject {
            clipboard_format: unsafe { RegisterClipboardFormatW(w!("Shell IDList Array")) } as u16,
            payload: build_shell_id_list_payload(folder_pidl, item_pidls),
        }
    }
}

// COM 接口方法的签名由 vtable 定死（裸指针入参），没法改成 `unsafe fn`
#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IDataObject_Impl for SingleFormatDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> Result<STGMEDIUM> {
        // SAFETY: 调用方保证 format 非空
        if unsafe { (*format).cfFormat } != self.clipboard_format {
            return Err(DV_E_FORMATETC.into());
        }
        global_copy(&self.payload)
    }

    fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> windows::core::HRESULT {
        // SAFETY: 调用方保证 format 非空
        if unsafe { (*format).cfFormat } == self.clipboard_format {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, _format: *const FORMATETC, _out: *mut FORMATETC) -> windows::core::HRESULT {
        E_NOTIMPL
    }

    fn SetData(&self, _format: *const FORMATETC, _medium: *const STGMEDIUM, _release: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, _direction: u32) -> Result<IEnumFORMATETC> {
        Err(E_NOTIMPL.into())
    }

    fn DAdvise(&self, _format: *const FORMATETC, _advise_flags: u32, _sink: Ref<IAdviseSink>) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _connection: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::SHParseDisplayName;

    fn data_object_of(paths: &[String]) -> IDataObject {
        SingleFormatDataObject::with_hdrop(paths).into()
    }

    #[test]
    fn hdrop_payload_round_trips_through_the_data_object() {
        let paths = vec![r"C:\photos\照片.jpg".to_owned(), r"C:\photos\b.png".to_owned()];
        assert_eq!(selected_paths(&data_object_of(&paths)), paths);
        assert_eq!(selected_paths(&data_object_of(&[])), Vec::<String>::new());
    }

    #[test]
    fn missing_format_yields_no_paths() {
        let fake = SingleFormatDataObject {
            clipboard_format: 0xFFFF,
            payload: Vec::new(),
        };
        let fake: IDataObject = fake.into();
        assert!(selected_paths(&fake).is_empty());
    }

    #[test]
    fn garbage_ida_payload_is_rejected_without_panicking() {
        assert!(paths_from_ida(&[]).is_empty());
        assert!(paths_from_ida(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]).is_empty());
        assert!(paths_from_ida(&[1, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x7F, 8, 0, 0, 0]).is_empty());
    }

    #[test]
    fn pidl_extent_steps_by_cb_which_already_counts_its_own_two_bytes() {
        // 两段：cb=3（奇数长，下一段不对齐）与 cb=20，再加 2 字节终止项
        let mut pidl = vec![0x03, 0x00, 0xAA];
        pidl.extend_from_slice(&[0x14, 0x00]);
        pidl.extend_from_slice(&[0xBB; 18]);
        pidl.extend_from_slice(&[0x00, 0x00]);
        assert_eq!(pidl.len(), 25);
        assert_eq!(pidl_extent(&pidl), (23, 25));
        assert_eq!(pidl_extent(&[0x00, 0x00]), (0, 2), "只有终止项");
        assert_eq!(pidl_extent(&[0x01, 0x00, 0x00]), (0, 0), "cb < 2 中止");
        assert_eq!(pidl_extent(&[0x10, 0x00, 0x01, 0x02]), (0, 0), "越过缓冲中止");
        assert_eq!(pidl_extent(&[0x03, 0x00, 0xAA]), (0, 0), "没有终止项");
        assert_eq!(pidl_extent(&[]), (0, 0));
    }

    #[test]
    fn ida_payload_parses_into_paths_for_real_files() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .expect("COM 初始化");
        let scratch = tempfile::tempdir().expect("临时目录");
        let folder = scratch.path().join("子目录");
        std::fs::create_dir_all(&folder).expect("建目录");
        let files = [folder.join("a.txt"), folder.join("b.txt")];
        for file in &files {
            std::fs::write(file, b"x").expect("写文件");
        }

        // 资源管理器给的 CIDA 形态：文件夹的**绝对** PIDL + 各项在文件夹里的**相对** PIDL（末段）
        let folder_pidl = parse_pidl(&folder);
        let item_pidls: Vec<Vec<u8>> = files.iter().map(|file| child_pidl(file)).collect();
        let item_slices: Vec<&[u8]> = item_pidls.iter().map(Vec::as_slice).collect();
        let data: IDataObject = SingleFormatDataObject::with_shell_id_list(&folder_pidl, &item_slices).into();
        let paths = selected_paths(&data);
        unsafe { CoUninitialize() };

        assert_eq!(paths.len(), 2, "{paths:?}");
        for (path, file) in paths.iter().zip(&files) {
            assert_eq!(
                std::fs::canonicalize(Path::new(path)).ok(),
                std::fs::canonicalize(file).ok(),
                "{path}"
            );
        }
    }

    #[test]
    fn a_real_shell_selection_of_many_items_yields_every_path() {
        // 2026-12-29 真机复验：400 项全选时 DLL 只拿到 16 条——用外壳自己造的选区对象把这条路径钉死
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().expect("COM 初始化");
        let scratch = tempfile::tempdir().expect("临时目录");
        let files: Vec<std::path::PathBuf> = (0..40).map(|idx| scratch.path().join(format!("f{idx:02}.bin"))).collect();
        for file in &files {
            std::fs::write(file, b"x").expect("写文件");
        }
        let wide: Vec<u16> = files[0].to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let mut absolute: *mut ITEMIDLIST = std::ptr::null_mut();
        unsafe { SHParseDisplayName(windows::core::PCWSTR(wide.as_ptr()), None, &mut absolute, 0, None) }
            .expect("解析路径");
        let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: absolute 是外壳分配的有效绝对 PIDL
        let folder: IShellFolder = unsafe { SHBindToParent(absolute, Some(&mut last)) }.expect("绑到父文件夹");
        let items: Vec<Vec<u16>> = files.iter().map(|file| even_units(&child_pidl(file))).collect();
        let pointers: Vec<*const ITEMIDLIST> = items.iter().map(|units| units.as_ptr() as *const ITEMIDLIST).collect();
        // SAFETY: pointers 都指向有效、2 字节对齐的相对 PIDL
        let data: IDataObject = unsafe { folder.GetUIObjectOf(HWND::default(), &pointers, None) }.expect("GetUIObjectOf");
        unsafe { CoTaskMemFree(Some(absolute as *const _)) };
        let paths = selected_paths(&data);
        unsafe { CoUninitialize() };

        assert_eq!(paths.len(), files.len(), "前几条：{:?}", &paths[..paths.len().min(4)]);
        assert_eq!(
            std::fs::canonicalize(Path::new(&paths[39])).ok(),
            std::fs::canonicalize(&files[39]).ok()
        );
    }

    /// 字节表 → 2 字节对齐的 UTF-16 码元表（PIDL 指针要求对齐）
    fn even_units(bytes: &[u8]) -> Vec<u16> {
        let mut units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        if bytes.len() % 2 == 1 {
            units.push(bytes[bytes.len() - 1] as u16);
        }
        units
    }

    /// 路径 → 绝对 PIDL 的字节（含终止项）
    fn parse_pidl(path: &Path) -> Vec<u8> {
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let mut absolute: *mut ITEMIDLIST = std::ptr::null_mut();
        unsafe { SHParseDisplayName(windows::core::PCWSTR(wide.as_ptr()), None, &mut absolute, 0, None) }
            .expect("解析路径");
        // SAFETY: absolute 是外壳分配的有效绝对 PIDL
        let bytes = unsafe { pidl_to_vec(absolute) };
        unsafe { CoTaskMemFree(Some(absolute as *const _)) };
        bytes
    }

    /// 路径 → 它在父文件夹里的相对 PIDL（末段）的字节（含终止项）
    fn child_pidl(path: &Path) -> Vec<u8> {
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let mut absolute: *mut ITEMIDLIST = std::ptr::null_mut();
        unsafe { SHParseDisplayName(windows::core::PCWSTR(wide.as_ptr()), None, &mut absolute, 0, None) }
            .expect("解析路径");
        let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: absolute 是外壳分配的有效绝对 PIDL
        let _parent: IShellFolder = unsafe { SHBindToParent(absolute, Some(&mut last)) }.expect("绑到父文件夹");
        // SAFETY: last 指向 absolute 内的末段
        let bytes = unsafe { pidl_to_vec(last) };
        unsafe { CoTaskMemFree(Some(absolute as *const _)) };
        bytes
    }

    /// 把 PIDL 指针处的整条链复制成字节：`cb` 已含自身 2 字节，按 `cb` 拷贝与前进；
    /// 终止项 `cb == 0` 占 2 字节，拷完即止
    unsafe fn pidl_to_vec(mut cursor: *const ITEMIDLIST) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        loop {
            // SAFETY: 调用方保证 cursor 指向有效 PIDL 的当前段；后续段的地址不保证对齐，所以逐字节读
            let cb = unsafe { std::ptr::read_unaligned(cursor as *const u16) } as usize;
            let length = cb.max(2);
            // SAFETY: 当前段共 cb 字节（终止项 2 字节）可读
            unsafe { out.extend_from_slice(std::slice::from_raw_parts(cursor as *const u8, length)) };
            if cb < 2 {
                break;
            }
            cursor = unsafe { (cursor as *const u8).add(cb) } as *const ITEMIDLIST;
        }
        out
    }
}
