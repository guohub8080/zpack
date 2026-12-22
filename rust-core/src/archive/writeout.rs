//! 条目落盘（zip / tar / 单流解压共用）。
//!
//! 覆盖语义：缺省跳过已存在——独占新建（O_EXCL）做原子探测，无 TOCTOU；`--force` 截断重写。
//! `跳过已存在: <路径>` 是过程日志，跳过计数由调用方汇总进结果的 `skipped`。
//! 写到一半失败就删掉这个文件（同 compress 的「中途失败删半成品」）；取消时保留。
//! 解压期间建的目录都记在 [`CreatedDirectories`] 里：解压失败 / 取消之后，这次才建出来、
//! 还空着的目录一并收走（已写出的文件照旧不回滚）。

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use super::EngineError;
use super::common::LogSink;
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 条目没给权限位时的新建文件权限
const DEFAULT_FILE_MODE: u32 = 0o644;

/// 新建目录的权限位
pub const DIRECTORY_MODE: u32 = 0o755;

/// 拷贝缓冲大小：256 KiB（相对 Go `io.Copy` 32 KiB 显著减少大文件落盘系统调用）
const COPY_BUFFER_BYTES: usize = 256 * 1024;

/// 触发目标文件预分配（`set_len`）的最小声明尺寸：小文件省一次额外元数据调用，大文件减少碎片
const PREALLOC_MIN_BYTES: u64 = 256 * 1024;

thread_local! {
    /// 解压工作线程复用的拷贝缓冲，避免海量小文件反复分配/清零 256 KiB 堆内存
    static REUSABLE_COPY_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// 落盘附加选项：已知解压尺寸（预分配）与原始修改时间（恢复 `mtime`）
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyFileOptions {
    /// 声明的未压缩字节数；达到 [`PREALLOC_MIN_BYTES`] 时预先 `set_len` 减少磁盘碎片
    pub expected_size: Option<u64>,
    /// 归档条目记录的修改时间；写出完成后在关闭句柄前尽最大努力恢复
    pub modified: Option<SystemTime>,
}

/// 目标文件的打开结果
pub enum TargetFile {
    /// 新建（或按 force 截断）成功，可以写入
    Created(File),
    /// 已存在且未要求覆盖：跳过（日志已发，计数由调用方加）
    Skipped,
}

/// 建目标文件所在的目录（`os.MkdirAll(filepath.Dir(path), 0o755)`）
pub fn ensure_parent_dir(target_path: &OsStr) -> Result<(), String> {
    ensure_directory(&gopath::dir_os(target_path))
}

/// 建目录（含祖先；`os.MkdirAll(path, 0o755)`），已存在不动。
/// 当前线程装着登记处（[`CreatedDirectories`]）时，这次才建出来的目录连同跟着建出来的祖先都记上
pub fn ensure_directory(dir_path: &OsStr) -> Result<(), String> {
    let created = missing_chain(dir_path);
    let made = gopath::mkdir_all_os(dir_path, DIRECTORY_MODE);
    if made.is_ok() {
        note_created(&created);
    }
    made
}

/// 这一轮解出新建的目录：从外到里记下每一个这次才建出来的目录（含跟着建出来的祖先）。
/// 解压失败 / 取消之后由解压入口收走还空着的——不留一地空目录；装着文件的照旧留着
/// （已写出的部分不回滚）。登记处按线程装：派工人的地方取出来，带给工人线程
#[derive(Clone, Default)]
pub struct CreatedDirectories(Arc<Mutex<Vec<PathBuf>>>);

thread_local! {
    /// 当前线程装着的登记处：一轮解出期间才有
    static CREATED_DIRECTORIES: RefCell<Option<CreatedDirectories>> = const { RefCell::new(None) };
}

impl CreatedDirectories {
    /// 在当前线程装上这一份登记处跑 `work`；跑完还原成原来装着的
    pub fn install<R>(self, work: impl FnOnce() -> R) -> R {
        CREATED_DIRECTORIES.with(|slot| {
            let previous = slot.replace(Some(self));
            let result = work();
            *slot.borrow_mut() = previous;
            result
        })
    }

    /// 把 `inherited`（派工人的那个线程当时装着的，见 [`Self::current`]）装到当前线程上跑 `work`
    pub fn carry<R>(inherited: Option<Self>, work: impl FnOnce() -> R) -> R {
        match inherited {
            Some(created) => created.install(work),
            None => work(),
        }
    }

    /// 当前线程装着的登记处；没在解压就是 None
    pub fn current() -> Option<Self> {
        CREATED_DIRECTORIES.with(|slot| slot.borrow().clone())
    }

    /// 收走这次建出来的目录里还空着的：从里往外删，删掉一层再试它上面一层；
    /// 里面有文件的目录原样留着。不在登记里的目录永远不碰（登记里只有建之前确实不在的路径），
    /// 而且只用 `remove_dir`——它只删得动空目录
    pub fn remove_empty(&self) {
        let mut created = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let mut removed_any = false;
            let mut idx = created.len();
            while idx > 0 {
                idx -= 1;
                let gone = !created[idx].exists() || std::fs::remove_dir(&created[idx]).is_ok();
                if gone {
                    created.swap_remove(idx);
                    removed_any = true;
                }
            }
            if !removed_any {
                return;
            }
        }
    }
}

/// `dir_path` 与它那些还不存在的祖先，从外到里（最靠近现有目录的那一层打头）
fn missing_chain(dir_path: &OsStr) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = Vec::new();
    let mut current = Some(Path::new(dir_path));
    while let Some(dir) = current {
        if dir.as_os_str().is_empty() || dir.exists() {
            break;
        }
        missing.push(dir.to_path_buf());
        current = dir.parent();
    }
    missing.reverse();
    missing
}

/// 把刚建出来的目录报给当前线程装着的登记处（没装就算了）
fn note_created(missing: &[PathBuf]) {
    if missing.is_empty() {
        return;
    }
    CREATED_DIRECTORIES.with(|slot| {
        if let Some(created) = slot.borrow().as_ref() {
            created
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(missing);
        }
    });
}

/// 目标文件所在目录的路径
pub fn parent_dir(target_path: &OsStr) -> OsString {
    gopath::dir_os(target_path)
}

/// 落地符号链接（tar / rar / iso 共用）：已存在即跳过（非 force）/ 删旧重建（force）——
/// 建链接没有 O_EXCL 等价物，用错误码原子判定；链接目标原样保留（相对链接语义才正确）。
/// 返回是否跳过
pub fn create_target_symlink(
    target_path: &OsStr,
    link_target: &GoStr,
    force_overwrite: bool,
    skipped_files: &AtomicI64,
    log: Option<&LogSink>,
) -> io::Result<bool> {
    ensure_parent_dir(target_path).map_err(io::Error::other)?;
    let link_target_os = link_target.to_os_string();
    match create_symlink(&link_target_os, target_path) {
        Ok(()) => Ok(false),
        Err(link_err) if link_err.kind() == io::ErrorKind::AlreadyExists && !force_overwrite => {
            if let Some(log) = log {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("跳过已存在: {}", target_path.to_string_lossy()),
                );
            }
            skipped_files.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
        Err(link_err) if link_err.kind() == io::ErrorKind::AlreadyExists => {
            remove_any(target_path)?;
            create_symlink(&link_target_os, target_path).map(|()| false)
        }
        Err(link_err) => Err(link_err),
    }
}

/// 建符号链接（目标原样保留）；Windows 上 `std` 要分文件链接 / 目录链接
pub fn create_symlink(link_target: &OsStr, link_path: &OsStr) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(link_target, link_path)
    }
    #[cfg(windows)]
    {
        // 目标此刻是否存在决定链接类型；不存在（悬空链接）按文件链接建
        let resolved_target = PathBuf::from(parent_dir(link_path)).join(link_target);
        match std::fs::metadata(&resolved_target) {
            Ok(target_info) if target_info.is_dir() => {
                std::os::windows::fs::symlink_dir(link_target, link_path)
            }
            _ => std::os::windows::fs::symlink_file(link_target, link_path),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link_target, link_path);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symbolic links are not supported on this platform",
        ))
    }
}

/// 删掉占着目标位置的任何东西（文件、链接、空目录）——`os.Remove` 的语义
pub fn remove_any(target_path: &OsStr) -> io::Result<()> {
    let is_dir = std::fs::symlink_metadata(target_path).is_ok_and(|path_info| path_info.is_dir());
    if is_dir {
        std::fs::remove_dir(target_path)
    } else {
        std::fs::remove_file(target_path)
    }
}

/// 打开目标文件：force = 截断重写；否则独占新建，已存在即跳过
pub fn open_target_file(
    target_path: &OsStr,
    file_mode: u32,
    force_overwrite: bool,
    log: Option<&LogSink>,
) -> Result<TargetFile, String> {
    let mut open_options = OpenOptions::new();
    open_options.write(true);
    if force_overwrite {
        open_options.create(true).truncate(true);
    } else {
        open_options.create_new(true);
    }
    // 权限位受 umask 约束（与 Go 相同）
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open_options.mode(if file_mode == 0 {
            DEFAULT_FILE_MODE
        } else {
            file_mode
        });
    }
    #[cfg(not(unix))]
    let _ = file_mode;
    match open_options.open(target_path) {
        Ok(target_file) => Ok(TargetFile::Created(target_file)),
        Err(open_err)
            if !force_overwrite
                && (open_err.kind() == io::ErrorKind::AlreadyExists
                    || (cfg!(windows)
                        && open_err.kind() == io::ErrorKind::PermissionDenied
                        && Path::new(target_path).is_dir())) =>
        {
            if let Some(log) = log {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("跳过已存在: {}", target_path.to_string_lossy()),
                );
            }
            Ok(TargetFile::Skipped)
        }
        Err(open_err) => Err(gopath::go_path_error_os("open", target_path, &open_err)),
    }
}

/// 把读流全部写进目标文件（文件随拷贝关闭）；返回写出字节数。
/// 读流中途出错就删掉写了一半的文件——留着空文件 / 半截文件，下一次不带 `--force` 重试会被
/// 当成「已存在」跳过，用户拿到的是一堆空文件。取消例外：已解出的文件保留。
/// 读侧的错误原样透出（损坏 / 取消检查点），写侧的错误带路径（`write <路径>: <原因>`）
pub fn copy_into_file(
    reader: &mut (impl Read + ?Sized),
    target_file: File,
    target_path: &OsStr,
) -> io::Result<u64> {
    copy_into_file_with_options(reader, target_file, target_path, CopyFileOptions::default())
}

/// 同 [`copy_into_file`]，附加预分配尺寸与原始修改时间恢复
pub fn copy_into_file_with_options(
    reader: &mut (impl Read + ?Sized),
    target_file: File,
    target_path: &OsStr,
    options: CopyFileOptions,
) -> io::Result<u64> {
    let copy_result = copy_into_open_file(reader, target_file, target_path, options);
    match copy_result {
        Ok(written_total) => Ok(written_total),
        Err(copy_err) if super::cancel::is_cancel_error(&copy_err) => Err(copy_err),
        Err(copy_err) => {
            // 目标文件已随上面的拷贝关闭，这里可以删了（Windows 上必须先关后删）；删不掉也不遮住原因
            let _ = std::fs::remove_file(target_path);
            Err(copy_err)
        }
    }
}

/// 目标文件已经建出来之后的失败收尾：解出没成功（取消除外）就删掉这个刚建的文件。
/// 密码错这类失败在开条目读流那一步就发生了，还没进 [`copy_into_file`]，所以收尾放在这里兜住
pub fn discard_created_file_on_failure<T>(
    outcome: Result<T, EngineError>,
    target_path: &OsStr,
) -> Result<T, EngineError> {
    match outcome {
        Ok(value) => Ok(value),
        Err(cancelled @ EngineError::Cancelled) => Err(cancelled),
        Err(failure) => {
            let _ = std::fs::remove_file(target_path);
            Err(failure)
        }
    }
}

/// 尽最大努力把目标文件修改时间恢复为归档记录值（不支持的文件系统静默忽略）
pub fn apply_modified_time(target_file: &File, modified: Option<SystemTime>) {
    if let Some(mtime) = modified {
        let _ = target_file.set_modified(mtime);
    }
}

/// 拷贝本体：读完读流写进打开的文件（复用线程本地 256 KiB 缓冲；大文件预分配；收尾恢复 `mtime`）
fn copy_into_open_file(
    reader: &mut (impl Read + ?Sized),
    mut target_file: File,
    target_path: &OsStr,
    options: CopyFileOptions,
) -> io::Result<u64> {
    let preallocated = options
        .expected_size
        .filter(|&size| size >= PREALLOC_MIN_BYTES)
        .filter(|&size| target_file.set_len(size).is_ok());

    let written_total = REUSABLE_COPY_BUFFER.with(|slot| match slot.try_borrow_mut() {
        Ok(mut reusable) => {
            if reusable.len() != COPY_BUFFER_BYTES {
                reusable.resize(COPY_BUFFER_BYTES, 0);
            }
            copy_loop(reader, &mut target_file, target_path, &mut reusable)
        }
        Err(_) => {
            let mut fallback = vec![0u8; COPY_BUFFER_BYTES];
            copy_loop(reader, &mut target_file, target_path, &mut fallback)
        }
    })?;

    // 预分配尺寸大于实际写出字节（例如稀疏或声明偏大）时截回真实长度，绝不留尾零
    if let Some(expected_len) = preallocated
        && written_total < expected_len
    {
        target_file.set_len(written_total).map_err(|truncate_err| {
            io::Error::other(gopath::go_path_error_os(
                "truncate",
                target_path,
                &truncate_err,
            ))
        })?;
    }
    apply_modified_time(&target_file, options.modified);
    Ok(written_total)
}

fn copy_loop(
    reader: &mut (impl Read + ?Sized),
    target_file: &mut File,
    target_path: &OsStr,
    buffer: &mut [u8],
) -> io::Result<u64> {
    let mut written_total: u64 = 0;
    loop {
        let read_len = reader.read(buffer)?;
        if read_len == 0 {
            return Ok(written_total);
        }
        target_file
            .write_all(&buffer[..read_len])
            .map_err(|write_err| {
                io::Error::other(gopath::go_path_error_os("write", target_path, &write_err))
            })?;
        written_total += read_len as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::LogLine;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("zpack-writeout-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 独占新建跳过已存在；force 截断重写；父目录自动建出来
    #[test]
    fn skip_and_force_semantics() {
        let dir = temp_dir("semantics");
        let target = dir.join("nested/dir/file.txt");
        ensure_parent_dir(target.as_os_str()).unwrap();
        let log_lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log: LogSink = {
            let log_lines = std::sync::Arc::clone(&log_lines);
            std::sync::Arc::new(move |log_line: &LogLine| {
                log_lines
                    .lock()
                    .expect("日志锁")
                    .push(log_line.message.clone())
            })
        };

        // 首次：新建并写入
        match open_target_file(target.as_os_str(), 0o600, false, Some(&log)).unwrap() {
            TargetFile::Created(file) => {
                copy_into_file(&mut b"first".as_slice(), file, target.as_os_str()).unwrap();
            }
            TargetFile::Skipped => panic!("目标不存在时不应跳过"),
        }
        // 再次：已存在，跳过并记日志
        assert!(matches!(
            open_target_file(target.as_os_str(), 0o600, false, Some(&log)).unwrap(),
            TargetFile::Skipped
        ));
        assert_eq!(log_lines.lock().expect("日志锁").len(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), b"first");

        // force：截断重写
        match open_target_file(target.as_os_str(), 0o600, true, Some(&log)).unwrap() {
            TargetFile::Created(file) => {
                copy_into_file(&mut b"second!".as_slice(), file, target.as_os_str()).unwrap();
            }
            TargetFile::Skipped => panic!("force 不应跳过"),
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"second!");

        // 目录占了目标位置：非 force 时 EEXIST 同样算跳过（不写穿目录）
        let dir_target = dir.join("nested/dir");
        assert!(matches!(
            open_target_file(dir_target.as_os_str(), 0o600, false, None).unwrap(),
            TargetFile::Skipped
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 给出一段数据之后报错的读流
    struct FailingReader {
        failure: fn() -> io::Error,
        given: bool,
    }

    impl Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.given {
                return Err((self.failure)());
            }
            self.given = true;
            buf[..4].copy_from_slice(b"half");
            Ok(4)
        }
    }

    fn data_failure() -> io::Error {
        io::Error::other("数据损坏")
    }

    /// 读流中途出错：写了一半的文件删掉；取消检查点抛出的错：文件保留
    #[test]
    fn failed_copy_removes_half_written_file() {
        let dir = temp_dir("half-written");

        let broken = dir.join("broken.txt");
        let TargetFile::Created(target_file) =
            open_target_file(broken.as_os_str(), 0o644, false, None).unwrap()
        else {
            panic!("目标不存在时不应跳过")
        };
        let copy_err = copy_into_file(
            &mut FailingReader {
                failure: data_failure,
                given: false,
            },
            target_file,
            broken.as_os_str(),
        )
        .expect_err("读流出错该报错");
        assert_eq!(copy_err.to_string(), "数据损坏");
        assert!(
            !broken.exists(),
            "写了一半的文件应删掉，重试才不会被当成已存在"
        );

        let cancelled = dir.join("cancelled.txt");
        let TargetFile::Created(target_file) =
            open_target_file(cancelled.as_os_str(), 0o644, false, None).unwrap()
        else {
            panic!("目标不存在时不应跳过")
        };
        copy_into_file(
            &mut FailingReader {
                failure: crate::archive::cancel::checkpoint_error,
                given: false,
            },
            target_file,
            cancelled.as_os_str(),
        )
        .expect_err("取消检查点该报错");
        assert_eq!(
            std::fs::read(&cancelled).unwrap(),
            b"half",
            "取消时已写出的内容保留"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 父目录路径按 `filepath.Dir` 取
    #[test]
    fn parent_dir_matches_filepath_dir() {
        assert_eq!(parent_dir(OsStr::new("/a/b/c.txt")), OsString::from("/a/b"));
        assert_eq!(parent_dir(OsStr::new("/a")), OsString::from("/"));
        assert_eq!(parent_dir(OsStr::new("a")), OsString::from("."));
    }

    /// 解压期间建的目录记进登记处（只记这次才建出来的，连同跟着建出来的祖先）；收走时只删
    /// 还空着的：装着文件的、原先就在的、没装登记处的线程建的一概不碰，嵌套的从里往外删干净
    #[test]
    fn created_directories_take_back_only_the_empty_new_ones() {
        let dir = temp_dir("created");
        std::fs::create_dir_all(dir.join("kept/inner")).unwrap();
        let created = CreatedDirectories::default();
        assert!(
            CreatedDirectories::current().is_none(),
            "没在解压就没有登记处"
        );
        let other_thread_dir = dir.clone();
        created.clone().install(|| {
            assert!(CreatedDirectories::current().is_some());
            ensure_directory(dir.join("fresh/one/two").as_os_str()).unwrap();
            ensure_directory(dir.join("fresh/full").as_os_str()).unwrap();
            std::fs::write(dir.join("fresh/full/file.txt"), "x").unwrap();
            // 原先就在的目录不记
            ensure_directory(dir.join("kept/inner").as_os_str()).unwrap();
            // 工人线程：没带登记处就不记，带了就记进同一份
            std::thread::spawn(move || {
                ensure_directory(other_thread_dir.join("untracked").as_os_str()).unwrap();
            })
            .join()
            .unwrap();
            let inherited = CreatedDirectories::current();
            let carried_dir = dir.clone();
            std::thread::spawn(move || {
                CreatedDirectories::carry(inherited, || {
                    ensure_directory(carried_dir.join("carried/deep").as_os_str()).unwrap();
                });
            })
            .join()
            .unwrap();
        });
        assert!(CreatedDirectories::current().is_none(), "跑完还原成没装");

        created.remove_empty();
        assert!(!dir.join("fresh/one").exists(), "空的一串从里往外删干净");
        assert!(
            dir.join("fresh/full/file.txt").exists(),
            "装着文件的目录留着"
        );
        assert!(dir.join("kept/inner").exists(), "原先就在的不碰");
        assert!(dir.join("untracked").exists(), "没装登记处建的不管");
        assert!(
            !dir.join("carried").exists(),
            "工人线程带过去的登记处是同一份"
        );
        // 再收一次：无事发生
        created.remove_empty();
        assert!(dir.join("fresh/full/file.txt").exists());
        assert!(dir.join("untracked").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 预分配 + 短流截断 + 修改时间恢复：声明尺寸大于实际读流时不留尾零，mtime 准确落盘
    #[test]
    fn preallocation_truncates_and_restores_mtime() {
        let dir = temp_dir("prealloc-mtime");
        let target = dir.join("payload.bin");
        let expected_mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let payload = vec![b'z'; 300_000];
        let TargetFile::Created(file) =
            open_target_file(target.as_os_str(), 0o644, false, None).unwrap()
        else {
            panic!("目标不存在时不应跳过");
        };
        let written = copy_into_file_with_options(
            &mut payload.as_slice(),
            file,
            target.as_os_str(),
            CopyFileOptions {
                expected_size: Some(400_000),
                modified: Some(expected_mtime),
            },
        )
        .unwrap();
        assert_eq!(written, payload.len() as u64);
        let restored_meta = std::fs::metadata(&target).unwrap();
        assert_eq!(restored_meta.len(), payload.len() as u64, "不能残留预分配尾零");
        assert_eq!(std::fs::read(&target).unwrap(), payload);
        let restored_mtime = restored_meta.modified().unwrap();
        let diff = restored_mtime
            .duration_since(expected_mtime)
            .or_else(|_| expected_mtime.duration_since(restored_mtime))
            .unwrap();
        assert!(diff.as_secs() <= 2, "mtime 应被恢复: diff={diff:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
