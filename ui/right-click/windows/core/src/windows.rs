//! Windows 专有的系统调用：注册表读写与桌面版安装目录发现。键表是纯数据（[`crate::registration`]），这里只碰 API。
//!
//! 只在 `windows` 目标上编译；`cargo test` 在本机跑得到这里的用例。

use std::io;
use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW,
    RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_WRITE,
    REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS, REG_SZ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};

use crate::paths::InstallLayout;
use crate::registration::{
    clean_install_location, directory_handler_key, file_handler_key, clsid_key, RegistrationPlan, RegistrationScope,
    RegistrationState, RegistryWrite, UnregistrationPlan, UNINSTALL_KEY, UNINSTALL_VALUE_INSTALL_LOCATION,
    VALUE_DLL_PATH, VALUE_HOST_PATH, VALUE_INSTALL_DIR,
};

/// 注册表值的访问标志组合（读字符串与可展开字符串）
fn read_string_flags() -> REG_ROUTINE_FLAGS {
    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ
}

/// 以 `\0` 结尾的 UTF-16 串
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 作用域对应的预定义根键
fn root_key(scope: RegistrationScope) -> HKEY {
    match scope {
        RegistrationScope::CurrentUser => HKEY_CURRENT_USER,
        RegistrationScope::Machine => HKEY_LOCAL_MACHINE,
    }
}

/// 把 Win32 错误码换成带动作说明的 `io::Error`
fn win32_error(code: WIN32_ERROR, action: &str) -> io::Error {
    if code == ERROR_SUCCESS {
        io::Error::other(format!("{action}：意外成功状态"))
    } else {
        io::Error::from_raw_os_error(code.0 as i32)
    }
}

/// `RegSetValueExW` 要的字节形态：UTF-16LE + 结尾 NUL
fn string_data(text: &str) -> Vec<u8> {
    wide(text).iter().flat_map(|unit| unit.to_le_bytes()).collect()
}

/// 键或值不存在
fn is_not_found(code: WIN32_ERROR) -> bool {
    code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND
}

/// `Option<&str>` → `PCWSTR`（`None` 即键的默认值）
fn optional_pcwstr(buffer: Option<&[u16]>) -> PCWSTR {
    buffer.map_or_else(PCWSTR::null, |units| PCWSTR(units.as_ptr()))
}

/// 读一个字符串值；键或值不存在返回 `Ok(None)`
pub fn read_registry_string(
    scope: RegistrationScope,
    subkey: &str,
    value: Option<&str>,
) -> io::Result<Option<String>> {
    let subkey_wide = wide(subkey);
    let value_wide = value.map(wide);
    let subkey_ptr = PCWSTR(subkey_wide.as_ptr());
    let value_ptr = optional_pcwstr(value_wide.as_deref());
    let mut byte_len: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            root_key(scope),
            subkey_ptr,
            value_ptr,
            read_string_flags(),
            None,
            None,
            Some(&mut byte_len),
        )
    };
    if is_not_found(status) {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, "读注册表失败"));
    }
    let mut buffer = vec![0u8; byte_len as usize];
    let mut written = byte_len;
    let status = unsafe {
        RegGetValueW(
            root_key(scope),
            subkey_ptr,
            value_ptr,
            read_string_flags(),
            None,
            Some(buffer.as_mut_ptr() as *mut _),
            Some(&mut written),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, "读注册表失败"));
    }
    let usable = (written as usize).min(buffer.len());
    let (pairs, _remainder) = buffer[..usable].as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let text = String::from_utf16_lossy(&units);
    Ok(Some(text.trim_end_matches('\0').to_owned()))
}

/// 写一个字符串值（REG_SZ），沿途的键不存在就建
pub fn write_registry_string(scope: RegistrationScope, write: &RegistryWrite) -> io::Result<()> {
    let subkey_wide = wide(&write.subkey);
    let name_wide = write.name.as_deref().map(wide);
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            root_key(scope),
            PCWSTR(subkey_wide.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, &format!("建注册表键失败：{}", write.subkey)));
    }
    let data = string_data(&write.data);
    let status = unsafe { RegSetValueExW(key, optional_pcwstr(name_wide.as_deref()), None, REG_SZ, Some(&data)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, &format!("写注册表值失败：{}", write.subkey)));
    }
    Ok(())
}

/// 删一个值（键或值不存在视为已删）
pub fn delete_registry_value(scope: RegistrationScope, subkey: &str, name: &str) -> io::Result<()> {
    let subkey_wide = wide(subkey);
    let name_wide = wide(name);
    let status = unsafe { RegDeleteKeyValueW(root_key(scope), PCWSTR(subkey_wide.as_ptr()), PCWSTR(name_wide.as_ptr())) };
    if is_not_found(status) {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, &format!("删注册表值失败：{subkey}")));
    }
    Ok(())
}

/// 递归删一个键（连同子键）；键不存在视为已删
pub fn delete_registry_key(scope: RegistrationScope, subkey: &str) -> io::Result<()> {
    let subkey_wide = wide(subkey);
    let mut key = HKEY::default();
    let status =
        unsafe { RegOpenKeyExW(root_key(scope), PCWSTR(subkey_wide.as_ptr()), None, KEY_ALL_ACCESS, &mut key) };
    if is_not_found(status) {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, &format!("打开注册表键失败：{subkey}")));
    }
    // 先清空内容再删键本身：`RegDeleteTreeW` 对「根句柄 + 子键路径」的权限要求各版本不一，直接拿键句柄最稳
    let status = unsafe { RegDeleteTreeW(key, PCWSTR::null()) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status != ERROR_SUCCESS {
        return Err(win32_error(status, &format!("清空注册表键失败：{subkey}")));
    }
    let status = unsafe { RegDeleteKeyW(root_key(scope), PCWSTR(subkey_wide.as_ptr())) };
    if !is_not_found(status) && status != ERROR_SUCCESS {
        return Err(win32_error(status, &format!("删注册表键失败：{subkey}")));
    }
    Ok(())
}

/// 把注册计划落到注册表
pub fn apply_registration(plan: &RegistrationPlan) -> io::Result<()> {
    for write in &plan.writes {
        write_registry_string(plan.scope, write)?;
    }
    Ok(())
}

/// 把注销计划落到注册表
pub fn apply_unregistration(plan: &UnregistrationPlan) -> io::Result<()> {
    for subkey in &plan.keys_to_delete {
        delete_registry_key(plan.scope, subkey)?;
    }
    if let Some((subkey, name)) = &plan.approved_value {
        delete_registry_value(plan.scope, subkey, name)?;
    }
    Ok(())
}

/// 读回登记状态（两种范围都看，谁先有值取谁）
pub fn read_registration_state() -> RegistrationState {
    let mut state = RegistrationState::default();
    let clsid = clsid_key();
    let file_handler = file_handler_key();
    let directory_handler = directory_handler_key();
    for scope in [RegistrationScope::CurrentUser, RegistrationScope::Machine] {
        if state.handler_clsid.is_none() {
            state.handler_clsid = read_registry_string(scope, &file_handler, None).ok().flatten();
        }
        if state.directory_handler_clsid.is_none() {
            state.directory_handler_clsid = read_registry_string(scope, &directory_handler, None).ok().flatten();
        }
        if state.dll_path.is_none() {
            state.dll_path = read_registry_string(scope, &clsid, Some(VALUE_DLL_PATH)).ok().flatten();
        }
        if state.install_dir.is_none() {
            state.install_dir = read_registry_string(scope, &clsid, Some(VALUE_INSTALL_DIR)).ok().flatten();
        }
        if state.host_path.is_none() {
            state.host_path = read_registry_string(scope, &clsid, Some(VALUE_HOST_PATH)).ok().flatten();
        }
    }
    state
}

/// 从卸载登记项发现桌面版安装目录（HKLM、HKCU 依次找，必须桌面壳与引擎两样都在）
pub fn discover_install_dir() -> Option<PathBuf> {
    [RegistrationScope::Machine, RegistrationScope::CurrentUser]
        .into_iter()
        .find_map(|scope| {
            let raw = read_registry_string(scope, UNINSTALL_KEY, Some(UNINSTALL_VALUE_INSTALL_LOCATION)).ok()??;
            let install_dir = PathBuf::from(clean_install_location(&raw));
            InstallLayout::new(&install_dir).is_complete().then_some(install_dir)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试专用子键：只在这里读写，用完即删
    const SCRATCH_KEY: &str = r"Software\zpack-explorer-menu-test";

    #[test]
    fn wide_strings_are_null_terminated() {
        assert_eq!(wide("ab"), vec![97, 98, 0]);
        assert_eq!(string_data("ab"), vec![97, 0, 98, 0, 0, 0]);
    }

    #[test]
    fn missing_registry_values_read_as_none_instead_of_errors() {
        let missing = read_registry_string(RegistrationScope::CurrentUser, SCRATCH_KEY, Some("InstallDir"))
            .expect("不存在的键不是错误");
        assert_eq!(missing, None);
    }

    #[test]
    fn round_trip_in_a_scratch_subkey_then_clean_up() {
        let scope = RegistrationScope::CurrentUser;
        let write = RegistryWrite {
            subkey: SCRATCH_KEY.to_owned(),
            name: Some("值".to_owned()),
            data: "C:\\Program Files\\zpack\\资源".to_owned(),
        };
        write_registry_string(scope, &write).expect("写临时键");
        assert_eq!(
            read_registry_string(scope, SCRATCH_KEY, Some("值")).expect("读回"),
            Some("C:\\Program Files\\zpack\\资源".to_owned())
        );
        let plan = UnregistrationPlan {
            scope,
            keys_to_delete: vec![SCRATCH_KEY.to_owned()],
            approved_value: None,
        };
        apply_unregistration(&plan).expect("删临时键");
        assert_eq!(read_registry_string(scope, SCRATCH_KEY, Some("值")).expect("已删"), None);
    }

    #[test]
    fn uninstall_entry_of_the_desktop_app_is_discovered_when_installed() {
        // 本机装了桌面版时能找到；没装时安静返回 None（CI 上两种都可能）
        if let Some(install_dir) = discover_install_dir() {
            assert!(InstallLayout::new(&install_dir).is_complete(), "{:?}", install_dir.display());
        }
    }
}
