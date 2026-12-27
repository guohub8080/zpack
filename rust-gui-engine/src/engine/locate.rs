//! 引擎定位：壳起子进程用的那个 zpack 在哪。
//!
//! 依次看这几处，头一个可执行的就是它：
//!
//! 1. 环境变量 `ZPACK_BIN`（与门禁脚本同名：指到哪个二进制就用哪个）
//! 2. 与壳同目录的伙伴文件——开发态两者在同一个 target/ 里（`zpack-gui` 旁边就是 `zpack`）
//! 3. 应用包的 Resources（打包态：`.app/Contents/MacOS/zpack-gui` → `.app/Contents/Resources/zpack`）
//! 4. 仓库的 `target/{debug,release}/zpack`（从壳所在目录与当前目录往上找）
//!
//! 不把自己当引擎：打包态壳与引擎的名字可能撞上，起出来的是又一个窗口。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// 开发期点名引擎的环境变量
pub const ENGINE_ENV: &str = "ZPACK_BIN";

/// 引擎的文件名（Windows 产物带扩展名）
pub const ENGINE_NAME: &str = if cfg!(windows) { "zpack.exe" } else { "zpack" };

/// 往上找仓库的层数
const REPO_SEARCH_DEPTH: usize = 8;

/// 测试用的覆盖：无头用例拿一个假引擎当被调方（答 `burn devices`、记下参数——有刻录机的流程
/// 没有硬件也要走得到）。不走环境变量：改它在多线程的测试进程里不安全
#[cfg(any(test, feature = "test-support"))]
static NAMED: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 测试用：把引擎换成 `path`，直到返回的守卫离开作用域
#[cfg(any(test, feature = "test-support"))]
pub fn pin(path: PathBuf) -> Pinned {
    *NAMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
    Pinned
}

/// [`pin`] 的守卫：离开作用域时换回来
#[cfg(any(test, feature = "test-support"))]
pub struct Pinned;

#[cfg(any(test, feature = "test-support"))]
impl Drop for Pinned {
    fn drop(&mut self) {
        *NAMED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// 测试点名的引擎（没点是 None）
#[cfg(any(test, feature = "test-support"))]
fn pinned() -> Option<PathBuf> {
    NAMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// 找引擎；都没有时返回的文案即对外错误
pub fn locate() -> Result<PathBuf, String> {
    // 测试点了名就用它（其余的定位规则一概不看）
    #[cfg(any(test, feature = "test-support"))]
    if let Some(path) = pinned() {
        return Ok(path);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    find(
        std::env::var_os(ENGINE_ENV),
        exe_dir.as_deref(),
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
}

/// [`locate`] 的可注入版：定位规则都在这里，环境变量、壳的位置、当前目录由调用方给
pub fn find(
    engine_env: Option<OsString>,
    exe_dir: Option<&Path>,
    current_dir: &Path,
) -> Result<PathBuf, String> {
    if let Some(path) = env_candidate(engine_env.as_deref(), exe_dir, current_dir) {
        return Ok(path);
    }
    if let Some(path) = exe_dir.and_then(sibling_candidate) {
        return Ok(path);
    }
    for start in [exe_dir, Some(current_dir)].into_iter().flatten() {
        if let Some(path) = repo_candidate(start) {
            return Ok(path);
        }
    }
    Err(MISSING_MESSAGE.to_string())
}

/// 都找不到时的话
const MISSING_MESSAGE: &str = "找不到引擎 zpack：应用包不完整，或开发期还没构建——先构建 CLI（cargo build -p zpack），或用环境变量 ZPACK_BIN 指定它的路径";

/// 环境变量指的那一个：相对路径先按当前目录算，再按壳所在目录算；空值与指错了的都跳过
fn env_candidate(
    engine_env: Option<&std::ffi::OsStr>,
    exe_dir: Option<&Path>,
    current_dir: &Path,
) -> Option<PathBuf> {
    let text = engine_env?;
    if text.is_empty() {
        return None;
    }
    let named = Path::new(text);
    let mut candidates = vec![named.to_path_buf(), current_dir.join(named)];
    if let Some(exe_dir) = exe_dir {
        candidates.push(exe_dir.join(named));
    }
    candidates.into_iter().find(|path| is_engine(path))
}

/// 壳的同目录与应用包 Resources（同时兼容 Windows/Linux Tauri 安装目录 `<exe_dir>/resources/zpack(.exe)`
/// 与 macOS `.app/Contents/Resources/zpack`）
fn sibling_candidate(exe_dir: &Path) -> Option<PathBuf> {
    let mut candidates = vec![
        exe_dir.join(ENGINE_NAME),
        exe_dir.join("resources").join(ENGINE_NAME),
        exe_dir.join("Resources").join(ENGINE_NAME),
    ];
    if let Some(parent_dir) = exe_dir.parent() {
        candidates.push(parent_dir.join("Resources").join(ENGINE_NAME));
        candidates.push(parent_dir.join("resources").join(ENGINE_NAME));
    }
    candidates
        .into_iter()
        .find(|candidate| is_engine(candidate))
}

/// 从 `start` 往上找 `<dir>/target/<profile>/zpack`
fn repo_candidate(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    for _ in 0..REPO_SEARCH_DEPTH {
        let current = dir?;
        for profile in ["debug", "release"] {
            let candidate = current.join("target").join(profile).join(ENGINE_NAME);
            if is_engine(&candidate) {
                return Some(candidate);
            }
        }
        dir = current.parent();
    }
    None
}

/// 是一个可执行的普通文件，且不是壳自己
fn is_engine(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if !is_executable_file(&metadata) {
        return false;
    }
    !std::env::current_exe().is_ok_and(|exe| same_file(&exe, path))
}

#[cfg(unix)]
fn is_executable_file(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

/// Windows 的文件没有执行位：是普通文件就算
#[cfg(not(unix))]
fn is_executable_file(_metadata: &std::fs::Metadata) -> bool {
    true
}

/// 两个路径指向同一个文件（解析软链接之后比）
fn same_file(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个可执行的文件（Windows 上没有执行位，是普通文件就算）
    fn touch_executable(path: &Path) {
        std::fs::write(path, "#!/bin/sh\n").expect("写文件");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                .expect("给执行位");
        }
    }

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("zpack-locate-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("target/debug")).expect("建目录");
            std::fs::create_dir_all(dir.join("app/Contents/MacOS")).expect("建目录");
            std::fs::create_dir_all(dir.join("app/Contents/Resources")).expect("建目录");
            std::fs::create_dir_all(dir.join("cwd")).expect("建目录");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 环境变量指了就用它：绝对路径、相对当前目录、相对壳所在目录都认；指错了的与没给执行位的跳过
    #[test]
    fn environment_variable_wins() {
        let scratch = Scratch::new("env");
        let exe_dir = scratch.0.join("app/Contents/MacOS");
        let current_dir = scratch.0.join("cwd");
        let named = scratch.0.join("engine/custom-zpack");
        std::fs::create_dir_all(named.parent().unwrap()).expect("建目录");
        touch_executable(&named);
        assert_eq!(
            find(
                Some(named.as_os_str().to_owned()),
                Some(&exe_dir),
                &current_dir
            ),
            Ok(named.clone())
        );

        // 相对路径：先按当前目录算
        let from_cwd = current_dir.join("engine/custom-zpack");
        std::fs::create_dir_all(from_cwd.parent().unwrap()).expect("建目录");
        touch_executable(&from_cwd);
        let relative = || Some(std::ffi::OsString::from("engine/custom-zpack"));
        assert_eq!(
            find(relative(), Some(&exe_dir), &current_dir),
            Ok(from_cwd.clone())
        );
        // 当前目录下没有，再看壳所在目录
        std::fs::remove_file(&from_cwd).expect("删文件");
        let from_exe = exe_dir.join("engine/custom-zpack");
        std::fs::create_dir_all(from_exe.parent().unwrap()).expect("建目录");
        touch_executable(&from_exe);
        assert_eq!(find(relative(), Some(&exe_dir), &current_dir), Ok(from_exe));

        // 指了一个没有执行位的文件：跳过它，按后面的规则找
        let sibling = exe_dir.join(ENGINE_NAME);
        touch_executable(&sibling);
        let plain = scratch.0.join("plain-zpack");
        std::fs::write(&plain, "x").expect("写文件");
        #[cfg(unix)]
        assert_eq!(
            find(
                Some(plain.as_os_str().to_owned()),
                Some(&exe_dir),
                &current_dir
            ),
            Ok(sibling.clone())
        );
        assert_eq!(
            find(
                Some(std::ffi::OsString::new()),
                Some(&exe_dir),
                &current_dir
            ),
            Ok(sibling)
        );
    }

    /// 同目录的伙伴文件优先于应用包的 Resources；两者都在时取同目录那个
    #[test]
    fn sibling_then_bundle_resources() {
        let scratch = Scratch::new("sibling");
        let exe_dir = scratch.0.join("app/Contents/MacOS");
        let current_dir = scratch.0.join("cwd");
        let resource = scratch.0.join("app/Contents/Resources").join(ENGINE_NAME);
        touch_executable(&resource);
        assert_eq!(
            find(None, Some(&exe_dir), &current_dir),
            Ok(resource.clone())
        );

        let sibling = exe_dir.join(ENGINE_NAME);
        touch_executable(&sibling);
        assert_eq!(find(None, Some(&exe_dir), &current_dir), Ok(sibling));

        // Windows / Linux Tauri 安装形态：`<install_dir>/zpack-tauri(.exe)` 旁边的 `<install_dir>/resources/zpack(.exe)`
        let win_install_dir = scratch.0.join("win-app");
        std::fs::create_dir_all(win_install_dir.join("resources")).expect("建 resources 子目录");
        let bundled_win_engine = win_install_dir.join("resources").join(ENGINE_NAME);
        touch_executable(&bundled_win_engine);
        assert_eq!(
            find(None, Some(&win_install_dir), &current_dir),
            Ok(bundled_win_engine)
        );
    }

    /// 仓库的 target：从壳所在目录往上找得到；壳不在仓库里（比如 /usr/bin）就看当前目录
    #[test]
    fn repo_target_is_found_upwards() {
        let scratch = Scratch::new("repo");
        let debug_engine = scratch.0.join("target/debug").join(ENGINE_NAME);
        touch_executable(&debug_engine);
        let deep = scratch.0.join("target/debug/deep/nested/dir");
        std::fs::create_dir_all(&deep).expect("建目录");
        assert_eq!(
            find(None, Some(&deep), &scratch.0.join("cwd")),
            Ok(debug_engine.clone())
        );

        let outside = Path::new("/usr/bin");
        assert_eq!(
            find(None, Some(outside), &scratch.0.join("cwd")),
            Ok(debug_engine.clone())
        );
        std::fs::remove_file(&debug_engine).expect("删文件");
        let release_engine = scratch.0.join("target/release").join(ENGINE_NAME);
        std::fs::create_dir_all(release_engine.parent().unwrap()).expect("建目录");
        touch_executable(&release_engine);
        assert_eq!(
            find(None, Some(outside), &scratch.0.join("cwd")),
            Ok(release_engine)
        );
    }

    /// 都没有：报的文案带着指路；目录不算引擎
    #[test]
    fn nothing_found_is_an_error() {
        let scratch = Scratch::new("missing");
        let exe_dir = scratch.0.join("app/Contents/MacOS");
        let dir_named = scratch.0.join("a-directory");
        std::fs::create_dir_all(&dir_named).expect("建目录");
        assert_eq!(
            find(
                Some(dir_named.as_os_str().to_owned()),
                Some(&exe_dir),
                &scratch.0.join("cwd")
            ),
            Err(MISSING_MESSAGE.to_string())
        );
    }

    /// 测试点名的引擎压过一切定位规则；守卫离开作用域就换回来
    #[test]
    fn a_pinned_engine_wins_until_its_guard_leaves() {
        assert!(pinned().is_none(), "别的用例点过名没换回来");
        let named = PathBuf::from("/nowhere/zpack-fake");
        let guard = pin(named.clone());
        assert_eq!(locate(), Ok(named.clone()));
        drop(guard);
        assert!(pinned().is_none());
    }
}
