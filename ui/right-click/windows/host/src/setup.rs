//! 注册 / 注销 / 查状态：把 DLL 与宿主放到固定位置，再写（删）注册表。
//!
//! 放哪里：当前用户 → `%LOCALAPPDATA%\zpack\explorer-menu\`；所有用户 → 桌面版安装目录的 `resources\`（安装器钩子
//! 也放这里）。DLL 被资源管理器占用时改名让路（旧文件等下次注册清理），新版落盘后重启资源管理器才生效。

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use std::os::windows::process::CommandExt;

use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use zpack_explorer_core::paths::{
    known_dirs, menu_dir, InstallLayout, ENGINE_DIR_NAME, HOST_EXE_FILE, SHELL_EXTENSION_DLL_FILE,
};
use zpack_explorer_core::registration::{
    RegistrationPlan, RegistrationScope, UnregistrationPlan,
};
use zpack_explorer_core::windows::{
    apply_registration, apply_unregistration, discover_install_dir, read_registration_state,
};

use crate::cli::{EXIT_NOT_REGISTERED, EXIT_OK};

/// cargo 给 DLL 的产物名（下划线），复制时改成连字符名
const CARGO_DLL_FILE: &str = "zpack_explorer_menu.dll";

/// 被占用的旧文件改名后的后缀前缀
const STALE_SUFFIX: &str = ".old-";

/// 「文件被占用」的错误码（ERROR_SHARING_VIOLATION）
const ERROR_SHARING_VIOLATION: i32 = 32;

/// 资源管理器的进程名
const EXPLORER_IMAGE: &str = "explorer.exe";

pub struct RegisterOptions {
    pub install_dir: Option<PathBuf>,
    pub scope: RegistrationScope,
    pub dry_run: bool,
    pub restart_explorer: bool,
}

pub struct UnregisterOptions {
    pub scope: RegistrationScope,
    pub dry_run: bool,
    pub restart_explorer: bool,
}

pub fn register(options: &RegisterOptions) -> Result<(), String> {
    let source_host = std::env::current_exe().map_err(|error| format!("找不到自己的路径：{error}"))?;
    let source_dir = source_host.parent().ok_or_else(|| "找不到自己所在目录".to_owned())?;
    let source_dll = [source_dir.join(SHELL_EXTENSION_DLL_FILE), source_dir.join(CARGO_DLL_FILE)]
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| format!("{} 里找不到 {SHELL_EXTENSION_DLL_FILE}：请从构建产物目录运行", source_dir.display()))?;

    let install_dir = options
        .install_dir
        .clone()
        .or_else(discover_install_dir)
        .ok_or_else(|| "找不到桌面版安装目录：请先安装 zpack 桌面版，或用 --install-dir 指定".to_owned())?;
    let layout = InstallLayout::new(&install_dir);
    if !layout.is_complete() {
        return Err(format!(
            "{} 里缺 zpack-tauri.exe 或 resources\\zpack.exe，不是桌面版安装目录",
            install_dir.display()
        ));
    }
    let target_dir = deployment_dir(options.scope, &layout)?;
    let target_dll = target_dir.join(SHELL_EXTENSION_DLL_FILE);
    let target_host = target_dir.join(HOST_EXE_FILE);
    let plan = RegistrationPlan::new(options.scope, &install_dir, &target_dll, &target_host);

    if options.dry_run {
        println!("[dry-run] 范围：{}", scope_label(options.scope));
        println!("[dry-run] 桌面版：{}", layout.desktop_app.display());
        println!("[dry-run] 引擎：{}", layout.engine.display());
        println!("[dry-run] 复制 {} → {}", source_dll.display(), target_dll.display());
        println!("[dry-run] 复制 {} → {}", source_host.display(), target_host.display());
        for write in &plan.writes {
            match &write.name {
                Some(name) => println!("[dry-run] 写 {} \\ {} = {}", write.subkey, name, write.data),
                None => println!("[dry-run] 写 {} \\ (默认) = {}", write.subkey, write.data),
            }
        }
        return Ok(());
    }

    let dll_result = deploy(&source_dll, &target_dll)?;
    let host_result = deploy(&source_host, &target_host)?;
    apply_registration(&plan).map_err(|error| describe_setup_error("写注册表", &error))?;

    println!("✓ 已登记右键菜单（{}）", scope_label(options.scope));
    println!("  DLL：{} （{dll_result}）", target_dll.display());
    println!("  宿主：{} （{host_result}）", target_host.display());
    println!("  桌面版：{}", layout.desktop_app.display());
    if options.restart_explorer {
        restart_explorer()?;
    } else {
        println!("提示：重启资源管理器后生效（任务管理器 → 重新启动「Windows 资源管理器」，或加 --restart-explorer）");
    }
    Ok(())
}

pub fn unregister(options: &UnregisterOptions) -> Result<(), String> {
    let scopes = [options.scope, other_scope(options.scope)];
    let plans: Vec<UnregistrationPlan> = scopes.iter().map(|scope| UnregistrationPlan::new(*scope)).collect();
    if options.dry_run {
        for plan in &plans {
            for subkey in &plan.keys_to_delete {
                println!("[dry-run] 删键 {} \\ {}", hive_label(plan.scope), subkey);
            }
            if let Some((subkey, name)) = &plan.approved_value {
                println!("[dry-run] 删值 {} \\ {} \\ {}", hive_label(plan.scope), subkey, name);
            }
        }
        return Ok(());
    }

    let mut errors: Vec<String> = Vec::new();
    for plan in &plans {
        if let Err(error) = apply_unregistration(plan) {
            errors.push(format!("{}：{}", scope_label(plan.scope), describe_setup_error("删注册表", &error)));
        }
    }
    let state = read_registration_state();
    if state.is_registered() {
        return Err(errors.into_iter().next().unwrap_or_else(|| "注销后仍有登记残留".to_owned()));
    }
    println!("✓ 已注销右键菜单");
    for file in deployed_files(&scopes) {
        // 注册时给被占用旧版改的名（`.old-<时间戳>`）也一并清掉；还在被用的删不掉就算了
        clean_stale_copies(&file);
        if file.is_file() && std::fs::remove_file(&file).is_err() {
            println!("  没能删除 {}（文件还在被使用，重启资源管理器后可手动删）", file.display());
        }
    }
    if options.restart_explorer {
        restart_explorer()?;
    } else {
        println!("提示：重启资源管理器后菜单项消失");
    }
    Ok(())
}

/// `--status`：打印登记状态，返回退出码
pub fn status() -> i32 {
    let state = read_registration_state();
    if !state.is_registered() {
        println!("未登记右键菜单");
        for (label, handler, ours) in [
            ("文件", &state.handler_clsid, state.file_handler_is_ours()),
            ("文件夹", &state.directory_handler_clsid, state.directory_handler_is_ours()),
        ] {
            if let Some(handler) = handler
                && !ours
            {
                println!("  {label}处理器键指向别的 CLSID：{handler}");
            }
        }
        if state.file_handler_is_ours() && !state.directory_handler_is_ours() {
            println!("  只登记了文件处理器，文件夹上右键不会出菜单：重新跑 --register 可补齐");
        } else if !state.file_handler_is_ours() && state.directory_handler_is_ours() {
            println!("  只登记了文件夹处理器，文件上右键不会出菜单：重新跑 --register 可补齐");
        }
        return EXIT_NOT_REGISTERED;
    }
    println!("已登记右键菜单");
    println!("  CLSID：{}", state.handler_clsid.as_deref().unwrap_or("-"));
    println!("  处理器键：文件 ✓  文件夹 ✓");
    if let Some(dll) = &state.dll_path {
        println!("  DLL：{dll} {}", if Path::new(dll).is_file() { "" } else { "（文件不存在！）" });
    }
    if let Some(host) = &state.host_path {
        println!("  宿主：{host} {}", if Path::new(host).is_file() { "" } else { "（文件不存在！）" });
    }
    if let Some(install_dir) = &state.install_dir {
        println!("  桌面版：{install_dir}");
        let engine = InstallLayout::new(Path::new(install_dir)).engine;
        println!("  引擎：{} {}", engine.display(), if engine.is_file() { "" } else { "（文件不存在！）" });
    }
    EXIT_OK
}

fn deployment_dir(scope: RegistrationScope, layout: &InstallLayout) -> Result<PathBuf, String> {
    match scope {
        RegistrationScope::CurrentUser => {
            let known = known_dirs().ok_or_else(|| "找不到 %LOCALAPPDATA%".to_owned())?;
            Ok(menu_dir(&known))
        }
        RegistrationScope::Machine => Ok(layout.install_dir.join(ENGINE_DIR_NAME)),
    }
}

/// 两种范围各自放文件的位置（注销时都要清）
fn deployed_files(scopes: &[RegistrationScope]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let install_dir = discover_install_dir();
    for scope in scopes {
        let dir = match scope {
            RegistrationScope::CurrentUser => known_dirs().map(|known| menu_dir(&known)),
            RegistrationScope::Machine => install_dir.as_ref().map(|layout_dir| layout_dir.join(ENGINE_DIR_NAME)),
        };
        if let Some(dir) = dir {
            files.push(dir.join(SHELL_EXTENSION_DLL_FILE));
            files.push(dir.join(HOST_EXE_FILE));
        }
    }
    files
}

/// 把 `source` 放到 `target`：同一路径或内容相同就不动；目标被占用就给旧文件改名让路
fn deploy(source: &Path, target: &Path) -> Result<&'static str, String> {
    if same_file(source, target) {
        return Ok("原地");
    }
    clean_stale_copies(target);
    if let (Ok(source_bytes), Ok(target_bytes)) = (std::fs::read(source), std::fs::read(target))
        && source_bytes == target_bytes
    {
        return Ok("已是最新");
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("建目录 {} 失败：{error}", parent.display()))?;
    }
    match std::fs::copy(source, target) {
        Ok(_) => Ok("已更新"),
        Err(error) if is_in_use(&error) => {
            let stale = stale_name(target);
            std::fs::rename(target, &stale).map_err(|rename_error| {
                format!("{} 被占用（改名也失败：{rename_error}）：请重启资源管理器后重试", target.display())
            })?;
            std::fs::copy(source, target).map_err(|error| format!("复制到 {} 失败：{error}", target.display()))?;
            Ok("已更新（旧版改名让路）")
        }
        Err(error) => Err(format!("复制到 {} 失败：{error}", target.display())),
    }
}

fn same_file(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn is_in_use(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

fn stale_name(target: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let mut name = target.to_string_lossy().into_owned();
    name.push_str(STALE_SUFFIX);
    name.push_str(&stamp.to_string());
    PathBuf::from(name)
}

/// 清掉上次让路留下的旧文件（还在被用的删不掉就算了）
fn clean_stale_copies(target: &Path) {
    let Some(parent) = target.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{file_name}{STALE_SUFFIX}")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn describe_setup_error(action: &str, error: &io::Error) -> String {
    if error.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) {
        format!("{action}被拒绝：--scope machine 要写 HKLM，请以管理员身份运行")
    } else {
        format!("{action}失败：{error}")
    }
}

fn scope_label(scope: RegistrationScope) -> &'static str {
    match scope {
        RegistrationScope::CurrentUser => "当前用户",
        RegistrationScope::Machine => "所有用户",
    }
}

fn hive_label(scope: RegistrationScope) -> &'static str {
    match scope {
        RegistrationScope::CurrentUser => "HKCU",
        RegistrationScope::Machine => "HKLM",
    }
}

fn other_scope(scope: RegistrationScope) -> RegistrationScope {
    match scope {
        RegistrationScope::CurrentUser => RegistrationScope::Machine,
        RegistrationScope::Machine => RegistrationScope::CurrentUser,
    }
}

/// 重启资源管理器：结束后再拉起（任务栏会闪一下）
fn restart_explorer() -> Result<(), String> {
    let status = Command::new("taskkill")
        .args(["/f", "/im", EXPLORER_IMAGE])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .map_err(|error| format!("结束资源管理器失败：{error}"))?;
    if !status.success() {
        println!("提示：资源管理器似乎没在运行（taskkill 返回 {status}）");
    }
    Command::new(EXPLORER_IMAGE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(|error| format!("重新拉起资源管理器失败：{error}"))?;
    println!("已重启资源管理器");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_names_keep_the_file_name_prefix() {
        let stale = stale_name(Path::new(r"C:\out\zpack-explorer-menu.dll"));
        assert!(stale.to_string_lossy().starts_with(r"C:\out\zpack-explorer-menu.dll.old-"), "{stale:?}");
    }

    #[test]
    fn stale_copies_left_by_a_previous_register_are_cleaned_but_not_the_live_file() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let live = scratch.path().join("zpack-explorer-menu.dll");
        std::fs::write(&live, b"live").expect("写现行文件");
        let stale = live.with_file_name(format!("zpack-explorer-menu.dll{STALE_SUFFIX}1700000000"));
        std::fs::write(&stale, b"old").expect("写让路的旧文件");
        let unrelated = scratch.path().join("zpack-explorer-menu-notes.txt");
        std::fs::write(&unrelated, b"x").expect("写无关文件");
        clean_stale_copies(&live);
        assert!(live.is_file(), "现行文件不能动");
        assert!(!stale.exists(), "让路的旧文件应被清掉");
        assert!(unrelated.is_file(), "别的文件不能误删");
    }

    #[test]
    fn deploy_skips_identical_copies_and_replaces_changed_ones() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let source = scratch.path().join("src").join("a.dll");
        std::fs::create_dir_all(source.parent().unwrap()).expect("建目录");
        std::fs::write(&source, b"v1").expect("写源");
        let target = scratch.path().join("bin").join("a.dll");
        assert_eq!(deploy(&source, &target).expect("首次"), "已更新");
        assert_eq!(deploy(&source, &target).expect("二次"), "已是最新");
        std::fs::write(&source, b"v2").expect("改源");
        assert_eq!(deploy(&source, &target).expect("更新"), "已更新");
        assert_eq!(std::fs::read(&target).unwrap(), b"v2");
        assert_eq!(deploy(&target, &target).expect("原地"), "原地");
    }

    #[test]
    fn access_denied_becomes_an_admin_hint() {
        let error = io::Error::from_raw_os_error(ERROR_ACCESS_DENIED.0 as i32);
        assert!(describe_setup_error("写注册表", &error).contains("管理员"));
        assert!(!describe_setup_error("写注册表", &io::Error::other("x")).contains("管理员"));
    }
}
