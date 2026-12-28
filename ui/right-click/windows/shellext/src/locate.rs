//! DLL 在资源管理器进程里怎么找到引擎与安装目录：登记时写在 CLSID 键下的 `InstallDir`。
//!
//! 一个进程只查一次并缓存：登记信息变了要重启资源管理器才生效，而换 DLL 本来就得重启。

use std::path::PathBuf;
use std::sync::OnceLock;

use zpack_explorer_core::paths::{engine_path, ENV_ENGINE};
use zpack_explorer_core::registration::{clean_install_location, clsid_key, RegistrationScope, VALUE_INSTALL_DIR};
use zpack_explorer_core::windows::{discover_install_dir, read_registry_string};

static INSTALL_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// 桌面版安装目录：CLSID 键的 `InstallDir`（HKCU、HKLM 依次找），退到卸载登记项
pub fn install_dir() -> Option<PathBuf> {
    INSTALL_DIR
        .get_or_init(|| {
            let registered = [RegistrationScope::CurrentUser, RegistrationScope::Machine]
                .into_iter()
                .filter_map(|scope| read_registry_string(scope, &clsid_key(), Some(VALUE_INSTALL_DIR)).ok().flatten())
                .map(|raw| PathBuf::from(clean_install_location(&raw)))
                .find(|install_dir| install_dir.is_dir());
            registered.or_else(discover_install_dir)
        })
        .clone()
}

/// 引擎：`ZPACK_BIN` 优先（测试与开发用），否则安装目录下的 `resources\zpack.exe`
pub fn engine_path_cached() -> Option<PathBuf> {
    if let Some(engine) = std::env::var_os(ENV_ENGINE).map(PathBuf::from).filter(|engine| engine.is_file()) {
        return Some(engine);
    }
    let engine = install_dir().map(|install_dir| engine_path(&install_dir))?;
    engine.is_file().then_some(engine)
}
