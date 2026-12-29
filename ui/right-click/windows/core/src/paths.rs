//! 固定目录与文件名：一律 `Path` 拼接，不手写分隔符。

use std::path::{Path, PathBuf};

/// CLI 与右键菜单共用的本地应用目录名（CLI 的 Debug 日志也落在这里）
pub const LOCAL_APP_DIR_NAME: &str = "zpack";

/// 右键菜单组件（DLL、宿主）在当前用户下的落脚点 `%LOCALAPPDATA%\zpack\explorer-menu`
pub const MENU_DIR_NAME: &str = "explorer-menu";

/// 任务文件目录名（相对组件目录）
pub const JOB_DIR_NAME: &str = "jobs";

/// 进度窗两个勾选框的记忆文件名
pub const JOB_WINDOW_PREFS_FILE: &str = "job-window-prefs.json";

/// 任务宿主的可执行文件名
pub const HOST_EXE_FILE: &str = "zpack-explorer-host.exe";

/// 外壳扩展 DLL 文件名
pub const SHELL_EXTENSION_DLL_FILE: &str = "zpack-explorer-menu.dll";

/// 桌面版安装目录里放引擎的子目录名（安装包把 zpack.exe 映射到 resources 下）
pub const ENGINE_DIR_NAME: &str = "resources";

/// 引擎可执行文件名
pub const ENGINE_EXE_FILE: &str = "zpack.exe";

/// 环境变量：DLL 交给宿主的桌面版安装目录
pub const ENV_INSTALL_DIR: &str = "ZPACK_EXPLORER_INSTALL_DIR";

/// 环境变量：点名引擎路径（rust-gui-engine 的定位规则第一个就看它）
pub const ENV_ENGINE: &str = "ZPACK_BIN";

/// 环境变量：设了它宿主只把将要做的事写到标准输出，不启动进程、不弹窗（测试与门禁用）
pub const ENV_DRY_RUN: &str = "ZPACK_EXPLORER_HOST_DRY_RUN";

/// 进程查找：Windows 上这两个环境变量总是存在
const ENV_LOCAL_APP_DATA: &str = "LOCALAPPDATA";

/// 进程查找：漫游应用数据目录的环境变量
const ENV_ROAMING_APP_DATA: &str = "APPDATA";

/// 两个已知目录：本地（任务文件、偏好）与漫游（桌面壳的收件箱）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDirs {
    pub local_app_data: PathBuf,
    pub roaming_app_data: PathBuf,
}

/// 从环境变量取已知目录；缺任何一个返回 `None`
pub fn known_dirs() -> Option<KnownDirs> {
    Some(KnownDirs {
        local_app_data: PathBuf::from(std::env::var_os(ENV_LOCAL_APP_DATA)?),
        roaming_app_data: PathBuf::from(std::env::var_os(ENV_ROAMING_APP_DATA)?),
    })
}

/// 右键菜单组件目录 `%LOCALAPPDATA%\zpack\explorer-menu`：DLL、宿主与偏好文件都放这里
pub fn menu_dir(known: &KnownDirs) -> PathBuf {
    known.local_app_data.join(LOCAL_APP_DIR_NAME).join(MENU_DIR_NAME)
}

/// 任务文件目录 `%LOCALAPPDATA%\zpack\explorer-menu\jobs`
pub fn job_dir(known: &KnownDirs) -> PathBuf {
    menu_dir(known).join(JOB_DIR_NAME)
}

/// 桌面壳的收件箱文件
pub fn inbox_path(known: &KnownDirs) -> PathBuf {
    known
        .roaming_app_data
        .join(crate::intent::DESKTOP_APP_IDENTIFIER)
        .join(crate::intent::LAUNCH_INTENT_INBOX_FILE)
}

/// 进度窗勾选框的记忆文件
pub fn prefs_path(known: &KnownDirs) -> PathBuf {
    menu_dir(known).join(JOB_WINDOW_PREFS_FILE)
}

/// 安装目录里的引擎 `<安装目录>\resources\zpack.exe`
pub fn engine_path(install_dir: &Path) -> PathBuf {
    install_dir.join(ENGINE_DIR_NAME).join(ENGINE_EXE_FILE)
}

/// 安装目录里的桌面壳 `<安装目录>\zpack-tauri.exe`
pub fn desktop_app_path(install_dir: &Path) -> PathBuf {
    install_dir.join(crate::intent::DESKTOP_APP_EXE_FILE)
}

/// 和 DLL 放在同一目录的宿主 `<目录>\zpack-explorer-host.exe`
pub fn host_path(sibling_dir: &Path) -> PathBuf {
    sibling_dir.join(HOST_EXE_FILE)
}

/// 桌面版安装目录的布局：桌面壳与引擎两个固定成员
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLayout {
    pub install_dir: PathBuf,
    pub desktop_app: PathBuf,
    pub engine: PathBuf,
}

impl InstallLayout {
    pub fn new(install_dir: &Path) -> InstallLayout {
        InstallLayout {
            install_dir: install_dir.to_path_buf(),
            desktop_app: desktop_app_path(install_dir),
            engine: engine_path(install_dir),
        }
    }

    /// 桌面壳与引擎都在，才谈得上移交
    pub fn is_complete(&self) -> bool {
        self.desktop_app.is_file() && self.engine.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_uses_path_joins_under_the_install_dir() {
        let install_dir = Path::new(r"C:\Program Files\zpack");
        let layout = InstallLayout::new(install_dir);
        assert_eq!(layout.install_dir, install_dir);
        assert_eq!(layout.desktop_app, install_dir.join("zpack-tauri.exe"));
        assert_eq!(layout.engine, install_dir.join("resources").join("zpack.exe"));

        // 缺任何一样都不算完整（这个路径在哪个机器上都不会存在）
        let empty = InstallLayout::new(Path::new(r"Z:\definitely\missing\zpack"));
        assert!(!empty.is_complete());
    }

    #[test]
    fn known_dirs_are_present_on_windows_and_derive_job_and_inbox_paths() {
        let known = known_dirs().expect("Windows 上 LOCALAPPDATA / APPDATA 总存在");
        assert_eq!(menu_dir(&known), known.local_app_data.join("zpack").join("explorer-menu"));
        assert_eq!(job_dir(&known), known.local_app_data.join("zpack").join("explorer-menu").join("jobs"));
        assert_eq!(
            inbox_path(&known),
            known.roaming_app_data.join("top.guohub.zpack").join("pending-launch-intent.json")
        );
        assert_eq!(prefs_path(&known), menu_dir(&known).join("job-window-prefs.json"));
        assert_eq!(host_path(Path::new(r"E:\out")), Path::new(r"E:\out").join("zpack-explorer-host.exe"));
    }
}
