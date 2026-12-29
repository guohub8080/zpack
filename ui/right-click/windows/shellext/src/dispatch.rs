//! 点击之后：写任务文件，拉起宿主。宿主取单即删，所有重活都在它那边。
//!
//! 宿主就在 DLL 旁边（安装器与 `--register` 都这么放）；安装目录与引擎路径顺手用环境变量交给它。

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use zpack_explorer_core::job::{new_job_file_path, HostJob, JOB_FILE_FLAG};
use zpack_explorer_core::menu::MenuAction;
use zpack_explorer_core::paths::{host_path, job_dir, known_dirs, ENV_ENGINE, ENV_INSTALL_DIR};

/// 点击一个动作之后要做的事
pub trait JobDispatch: Send + Sync {
    /// 出错原因（会弹给用户看）
    fn invoke(&self, action: &MenuAction, paths: &[String]) -> Result<(), String>;
}

/// 真实派发：任务文件 + `zpack-explorer-host.exe --zpack-job-file <路径>`
pub struct HostLauncher;

impl JobDispatch for HostLauncher {
    fn invoke(&self, action: &MenuAction, paths: &[String]) -> Result<(), String> {
        let known = known_dirs().ok_or_else(|| "找不到 %LOCALAPPDATA% / %APPDATA%".to_owned())?;
        let job_file = new_job_file_path(&job_dir(&known));
        HostJob::from_action(action, paths)
            .write_to(&job_file)
            .map_err(|error| format!("写任务文件失败：{error}"))?;
        match spawn_host(&job_file) {
            Ok(()) => Ok(()),
            Err(error) => {
                // 宿主没起来就不能留一张没人取的单
                let _ = std::fs::remove_file(&job_file);
                Err(error)
            }
        }
    }
}

fn spawn_host(job_file: &Path) -> Result<(), String> {
    let host = dll_dir()
        .map(|dir| host_path(&dir))
        .filter(|host| host.is_file())
        .ok_or_else(|| "找不到任务宿主 zpack-explorer-host.exe，请重新运行 zpack-explorer-host.exe --register".to_owned())?;
    let mut command = Command::new(&host);
    command
        .arg(JOB_FILE_FLAG)
        .arg(job_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    if let Some(install_dir) = crate::locate::install_dir() {
        command.env(ENV_INSTALL_DIR, &install_dir);
    }
    if let Some(engine) = crate::locate::engine_path_cached() {
        command.env(ENV_ENGINE, &engine);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("启动任务宿主失败（{}）：{error}", host.display()))
}

static DLL_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// 本 DLL 所在目录（测试二进制里就是测试程序所在目录）
pub fn dll_dir() -> Option<PathBuf> {
    DLL_DIR
        .get_or_init(|| {
            let mut module = HMODULE::default();
            // SAFETY: 传的是本模块内函数的地址，配合 FROM_ADDRESS 标志取回本模块句柄
            unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                    PCWSTR(dll_dir as *const () as usize as *const u16),
                    &mut module,
                )
            }
            .ok()?;
            let mut buffer = vec![0u16; 32_768];
            let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
            (length > 0 && length < buffer.len()).then(|| {
                PathBuf::from(String::from_utf16_lossy(&buffer[..length]))
                    .parent()
                    .map(Path::to_path_buf)
            })?
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_path_is_a_sibling_of_this_module() {
        let dir = dll_dir().expect("测试程序一定有自己的目录");
        assert!(dir.is_dir());
        assert_eq!(host_path(&dir), dir.join("zpack-explorer-host.exe"));
    }
}
