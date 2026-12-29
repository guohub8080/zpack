//! 注册表键表：外壳扩展怎么登记到资源管理器。这里只有纯数据，实际读写经 [`crate::windows`]（宿主调用）。
//!
//! 两种范围：`CurrentUser` 只写 HKCU（不需要管理员，只对当前用户生效）；`Machine` 写 HKLM（所有用户）。
//! 资源管理器读的是 HKCR 合并视图，所以键路径都不带根，写入时再套根。
//!
//! 登记内容：
//! - `Software\Classes\CLSID\{CLSID}`：COM 服务器（`InprocServer32` = DLL 路径，`ThreadingModel` = Apartment），
//!   外加 DLL 自己要用的三个值 `InstallDir` / `DllPath` / `HostPath`
//! - `Software\Classes\*\shellex\ContextMenuHandlers\zpack` 与 `…\Directory\shellex\ContextMenuHandlers\zpack`：
//!   告诉资源管理器「文件」和「文件夹」右键找这个 CLSID
//! - `Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved`：批准名单里加一行（Machine 范围必需）

use std::path::Path;

use crate::APP_NAME;
use crate::SHELL_EXTENSION_CLSID;

/// 注册表键的层级分隔符（不是文件路径）
const REGISTRY_SEPARATOR: &str = "\\";

/// HKCR 下 COM 服务器所在分支
const CLSID_BRANCH: &str = "Software\\Classes\\CLSID";

/// 「任意文件」右键处理器分支
const FILE_HANDLER_BRANCH: &str = "Software\\Classes\\*\\shellex\\ContextMenuHandlers";

/// 「文件夹」右键处理器分支
const DIRECTORY_HANDLER_BRANCH: &str = "Software\\Classes\\Directory\\shellex\\ContextMenuHandlers";

/// 已批准外壳扩展名单
const APPROVED_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Approved";

/// 进程内服务器子键
const INPROC_SERVER32_KEY: &str = "InprocServer32";

/// `ThreadingModel` 值名
const THREADING_MODEL_VALUE: &str = "ThreadingModel";

/// 套间线程模型：资源管理器以 STA 调 `IContextMenu`，DLL 不自建线程
const APARTMENT_THREADING: &str = "Apartment";

/// 批准名单里 CLSID 的显示名
const EXTENSION_FRIENDLY_NAME: &str = "zpack 右键菜单";

/// 桌面版安装包（Tauri NSIS）留下的卸载登记项
pub const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\zpack";

/// 卸载登记项里的安装目录值名
pub const UNINSTALL_VALUE_INSTALL_LOCATION: &str = "InstallLocation";

/// CLSID 键下记录的值：桌面版安装目录（含 `zpack-tauri.exe` 与 `resources\zpack.exe`）
pub const VALUE_INSTALL_DIR: &str = "InstallDir";

/// CLSID 键下记录的值：DLL 自身路径（DLL 被复制到别处时仍能找回登记的那份）
pub const VALUE_DLL_PATH: &str = "DllPath";

/// CLSID 键下记录的值：任务宿主路径
pub const VALUE_HOST_PATH: &str = "HostPath";

/// 注册范围
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationScope {
    /// 当前用户：HKCU，不需要管理员
    CurrentUser,
    /// 所有用户：HKLM，需要管理员
    Machine,
}

impl RegistrationScope {
    /// 命令行取值
    pub fn as_str(self) -> &'static str {
        match self {
            RegistrationScope::CurrentUser => "user",
            RegistrationScope::Machine => "machine",
        }
    }

    /// 解析命令行取值；其它一律报错
    pub fn parse(wire: &str) -> Result<RegistrationScope, String> {
        match wire {
            "user" => Ok(RegistrationScope::CurrentUser),
            "machine" => Ok(RegistrationScope::Machine),
            other => Err(format!("未知的注册范围：{other}（可用 user / machine）")),
        }
    }
}

/// 一条要写进注册表的值
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryWrite {
    /// 相对根的子键（HKCR 视图里的写法）
    pub subkey: String,
    /// 值名；`None` 即键的默认值
    pub name: Option<String>,
    /// 文本数据
    pub data: String,
}

/// 一次注册要写的全部内容
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationPlan {
    pub scope: RegistrationScope,
    pub writes: Vec<RegistryWrite>,
}

impl RegistrationPlan {
    /// 登记 `install_dir` 这套桌面版（宿主与 DLL 在 `dll_path` / `host_path`）
    pub fn new(scope: RegistrationScope, install_dir: &Path, dll_path: &Path, host_path: &Path) -> RegistrationPlan {
        let clsid_key = clsid_key();
        RegistrationPlan {
            scope,
            writes: vec![
                RegistryWrite {
                    subkey: clsid_key.clone(),
                    name: None,
                    data: EXTENSION_FRIENDLY_NAME.to_owned(),
                },
                RegistryWrite {
                    subkey: clsid_key.clone(),
                    name: Some(VALUE_INSTALL_DIR.to_owned()),
                    data: install_dir.to_string_lossy().into_owned(),
                },
                RegistryWrite {
                    subkey: clsid_key.clone(),
                    name: Some(VALUE_DLL_PATH.to_owned()),
                    data: dll_path.to_string_lossy().into_owned(),
                },
                RegistryWrite {
                    subkey: clsid_key.clone(),
                    name: Some(VALUE_HOST_PATH.to_owned()),
                    data: host_path.to_string_lossy().into_owned(),
                },
                RegistryWrite {
                    subkey: join_key(&[&clsid_key, INPROC_SERVER32_KEY]),
                    name: None,
                    data: dll_path.to_string_lossy().into_owned(),
                },
                RegistryWrite {
                    subkey: join_key(&[&clsid_key, INPROC_SERVER32_KEY]),
                    name: Some(THREADING_MODEL_VALUE.to_owned()),
                    data: APARTMENT_THREADING.to_owned(),
                },
                RegistryWrite {
                    subkey: file_handler_key(),
                    name: None,
                    data: SHELL_EXTENSION_CLSID.to_owned(),
                },
                RegistryWrite {
                    subkey: directory_handler_key(),
                    name: None,
                    data: SHELL_EXTENSION_CLSID.to_owned(),
                },
                RegistryWrite {
                    subkey: APPROVED_KEY.to_owned(),
                    name: Some(SHELL_EXTENSION_CLSID.to_owned()),
                    data: EXTENSION_FRIENDLY_NAME.to_owned(),
                },
            ],
        }
    }
}

/// 一次注销要删的全部内容
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnregistrationPlan {
    pub scope: RegistrationScope,
    /// 整键删除：只删本扩展独占的键，共享的父键留着
    pub keys_to_delete: Vec<String>,
    /// 批准名单里只删自己那一项
    pub approved_value: Option<(String, String)>,
}

impl UnregistrationPlan {
    pub fn new(scope: RegistrationScope) -> UnregistrationPlan {
        UnregistrationPlan {
            scope,
            keys_to_delete: vec![file_handler_key(), directory_handler_key(), clsid_key()],
            approved_value: Some((APPROVED_KEY.to_owned(), SHELL_EXTENSION_CLSID.to_owned())),
        }
    }
}

/// `--status` 读回来的登记状态
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistrationState {
    /// 「文件」处理器键（`*\shellex\ContextMenuHandlers\zpack`）里登记的 CLSID
    pub handler_clsid: Option<String>,
    /// 「文件夹」处理器键（`Directory\shellex\ContextMenuHandlers\zpack`）里登记的 CLSID
    pub directory_handler_clsid: Option<String>,
    pub dll_path: Option<String>,
    pub install_dir: Option<String>,
    pub host_path: Option<String>,
}

impl RegistrationState {
    /// 「文件」处理器键指向我们
    pub fn file_handler_is_ours(&self) -> bool {
        self.handler_clsid.as_deref() == Some(SHELL_EXTENSION_CLSID)
    }

    /// 「文件夹」处理器键指向我们
    pub fn directory_handler_is_ours(&self) -> bool {
        self.directory_handler_clsid.as_deref() == Some(SHELL_EXTENSION_CLSID)
    }

    /// COM 服务器与两个处理器键都在才算已注册（只登记了一半的，菜单只在文件或只在文件夹上出现）
    pub fn is_registered(&self) -> bool {
        self.file_handler_is_ours() && self.directory_handler_is_ours() && self.dll_path.is_some()
    }
}

/// COM 服务器键 `Software\Classes\CLSID\{CLSID}`
pub fn clsid_key() -> String {
    join_key(&[CLSID_BRANCH, SHELL_EXTENSION_CLSID])
}

/// 「任意文件」右键处理器键 `Software\Classes\*\shellex\ContextMenuHandlers\zpack`
pub fn file_handler_key() -> String {
    handler_key(FILE_HANDLER_BRANCH)
}

/// 「文件夹」右键处理器键 `Software\Classes\Directory\shellex\ContextMenuHandlers\zpack`
pub fn directory_handler_key() -> String {
    handler_key(DIRECTORY_HANDLER_BRANCH)
}

/// 处理器键 `<分支>\zpack`
fn handler_key(branch: &str) -> String {
    join_key(&[branch, APP_NAME])
}

/// 批准名单键（两种范围各一份）
pub fn approved_key() -> &'static str {
    APPROVED_KEY
}

/// 拼注册表子键（不是文件路径，可以手拼分隔符）
fn join_key(parts: &[&str]) -> String {
    parts.join(REGISTRY_SEPARATOR)
}

/// 卸载登记项的安装目录值带引号（Tauri NSIS 模板写成 `"C:\Program Files\zpack"`），去掉成对的引号
pub fn clean_install_location(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_plan_lists_every_key_and_value() {
        let plan = RegistrationPlan::new(
            RegistrationScope::CurrentUser,
            Path::new(r"C:\Program Files\zpack"),
            Path::new(r"C:\Program Files\zpack\resources\zpack-explorer-menu.dll"),
            Path::new(r"C:\Program Files\zpack\resources\zpack-explorer-host.exe"),
        );
        assert_eq!(plan.scope, RegistrationScope::CurrentUser);
        let write = |subkey: &str, name: Option<&str>| {
            plan.writes
                .iter()
                .find(|write| write.subkey == subkey && write.name.as_deref() == name)
                .unwrap_or_else(|| panic!("缺 {subkey} / {name:?}"))
                .data
                .clone()
        };
        let clsid = clsid_key();
        assert_eq!(clsid, r"Software\Classes\CLSID\{4AA070E5-55C2-4C37-90E0-BAB2437AA1A3}");
        assert_eq!(write(&clsid, None), "zpack 右键菜单");
        assert_eq!(write(&clsid, Some(VALUE_INSTALL_DIR)), r"C:\Program Files\zpack");
        assert_eq!(write(&clsid, Some(VALUE_HOST_PATH)), r"C:\Program Files\zpack\resources\zpack-explorer-host.exe");
        assert_eq!(
            write(&join_key(&[&clsid, INPROC_SERVER32_KEY]), None),
            r"C:\Program Files\zpack\resources\zpack-explorer-menu.dll"
        );
        assert_eq!(write(&join_key(&[&clsid, INPROC_SERVER32_KEY]), Some(THREADING_MODEL_VALUE)), "Apartment");
        assert_eq!(
            write(r"Software\Classes\*\shellex\ContextMenuHandlers\zpack", None),
            SHELL_EXTENSION_CLSID
        );
        assert_eq!(
            write(r"Software\Classes\Directory\shellex\ContextMenuHandlers\zpack", None),
            SHELL_EXTENSION_CLSID
        );
        assert_eq!(write(APPROVED_KEY, Some(SHELL_EXTENSION_CLSID)), "zpack 右键菜单");
        assert_eq!(plan.writes.len(), 9);
    }

    #[test]
    fn unregistration_only_removes_owned_keys_and_own_approved_entry() {
        let plan = UnregistrationPlan::new(RegistrationScope::Machine);
        assert_eq!(
            plan.keys_to_delete,
            vec![
                r"Software\Classes\*\shellex\ContextMenuHandlers\zpack".to_owned(),
                r"Software\Classes\Directory\shellex\ContextMenuHandlers\zpack".to_owned(),
                clsid_key(),
            ]
        );
        assert_eq!(plan.approved_value, Some((APPROVED_KEY.to_owned(), SHELL_EXTENSION_CLSID.to_owned())));
    }

    #[test]
    fn scope_parses_cli_words_and_rejects_others() {
        assert_eq!(RegistrationScope::parse("user"), Ok(RegistrationScope::CurrentUser));
        assert_eq!(RegistrationScope::parse("machine"), Ok(RegistrationScope::Machine));
        assert!(RegistrationScope::parse("all").is_err());
        assert_eq!(RegistrationScope::CurrentUser.as_str(), "user");
        assert_eq!(RegistrationScope::Machine.as_str(), "machine");
    }

    #[test]
    fn install_location_quotes_are_stripped_but_plain_values_untouched() {
        assert_eq!(clean_install_location(r#""C:\Program Files\zpack""#), r"C:\Program Files\zpack");
        assert_eq!(clean_install_location(r"C:\Users\me\AppData\Local\zpack"), r"C:\Users\me\AppData\Local\zpack");
        assert_eq!(clean_install_location("  "), "");
    }

    #[test]
    fn state_requires_matching_clsid_and_dll() {
        assert!(!RegistrationState::default().is_registered());
        let partial = RegistrationState {
            handler_clsid: Some("{00000000-0000-0000-0000-000000000000}".to_owned()),
            directory_handler_clsid: Some(SHELL_EXTENSION_CLSID.to_owned()),
            dll_path: Some("x.dll".to_owned()),
            ..Default::default()
        };
        assert!(!partial.is_registered());
        let full = RegistrationState {
            handler_clsid: Some(SHELL_EXTENSION_CLSID.to_owned()),
            directory_handler_clsid: Some(SHELL_EXTENSION_CLSID.to_owned()),
            dll_path: Some("x.dll".to_owned()),
            ..Default::default()
        };
        assert!(full.is_registered());
    }

    #[test]
    fn a_missing_directory_handler_key_is_not_fully_registered() {
        // 只剩「文件」处理器键（文件夹那条被别的东西顶掉或没写成）：文件上右键有菜单、文件夹上没有
        let files_only = RegistrationState {
            handler_clsid: Some(SHELL_EXTENSION_CLSID.to_owned()),
            dll_path: Some("x.dll".to_owned()),
            ..Default::default()
        };
        assert!(files_only.file_handler_is_ours());
        assert!(!files_only.directory_handler_is_ours());
        assert!(!files_only.is_registered(), "两个处理器键都指向我们才算登记完整");
    }
}
