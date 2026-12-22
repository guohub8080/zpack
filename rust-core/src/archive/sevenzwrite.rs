//! 7z 写入：压缩与打包策略全交官方 7-Zip C++ 引擎（[`super::sevenzcli`]），本层只做四件事
//! （`core/sevenz.go` 的移植）：
//! 1. 路径坐标系——7z 存名 = 相对 cwd 的路径（绝对路径一律截成 basename 丢目录树），
//!    快路径选公共基目录 chdir + `@listfile` 相对名；散装多根输入兜底暂存目录硬链接克隆树
//! 2. 密码——`-p` + `-mhe=on`（头加密 = 文件名也加密，7z 相对 zip 的核心优势）
//! 3. 进度——7z 非 tty 零输出，轮询归档体积 5 秒一报
//! 4. stderr——fd 2 临时接管（捕获 + 实时转发），退出码 ≥ 2 时带尾部行报错
//!
//! 比 Go 多做对的：非常规文件 / 非 UTF-8 文件名在动工前点名报错（Go 交给 7z，报的是英文）；
//! 清单文件与暂存目录都落在临时目录（跟着 `--temp-dir` 走）——Go 的清单写在用户的工作目录里，
//! 进程被杀就留下一个残file；引擎报警告时核对归档里的条目名——源文件在压缩途中读不到，
//! 7z 只给退出码 1，Go 照报成功（`file_count` 还是收集时的数），这里按失败处理并删半成品。

use std::ffi::CString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::collect::CompressTask;
use super::common::{LogSink, format_bytes, report_log};
use super::sevenzcli;
use super::tarwrite::output_size;
use super::{CompressOptions, CompressStats, EngineError, Logger};
use crate::contract::gopath;
use crate::contract::gostr::{bytes_to_os_string, os_str_to_bytes};
use crate::contract::gotext;

/// 进程级互斥：chdir 是全局状态——7z 写入全程串行
static SEVENZ_PROCESS_MUTEX: Mutex<()> = Mutex::new(());

/// 进度轮询间隔（7z 非 tty 零进度输出——轮询归档体积补进度）
const PROGRESS_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// 进度线程检查停止标记的粒度
const PROGRESS_POLL_SLICE: Duration = Duration::from_millis(100);

/// 7z 的退出码：警告（容忍，日志提示）
const EXIT_WARNING: i32 = 1;

/// 失败时带上的 stderr 尾部行数
const FAILURE_TAIL_LINES: usize = 8;

/// 清单文件名前缀
const LISTFILE_PREFIX: &str = ".zpack-7z-list-";

/// 同目录原子替换临时归档前缀
const STAGING_ARCHIVE_PREFIX: &str = ".zpack-7z-out-";

/// 暂存目录名前缀
const STAGING_DIR_PREFIX: &str = "zpack-7z-stage-";

/// 目录的权限位（受 umask 约束）
const DIRECTORY_MODE: u32 = 0o755;

/// 7z 引擎透传 `-mmt=` 的线程数上限（对齐 CLI `--jobs 1..=64` 契约范围）
const SEVENZ_MAX_THREADS: usize = 64;

/// 物理内存预算比例（Bandizip v7.40 口径：24% 物理内存，避免高压档多线程把宿主内存打爆）
const SEVENZ_RAM_BUDGET_PCT: u64 = 24;

/// 7z 物理内存预算保底值（256 MiB）
const SEVENZ_RAM_BUDGET_MIN_BYTES: u64 = 256 << 20;

/// 物理内存护栏下保底并发线程数（Bandizip v7.40 同口径）
const SEVENZ_RAM_GUARD_MIN_THREADS: usize = 2;

/// 引擎没有任何输出时的占位文案
const NO_ENGINE_OUTPUT_TEXT: &str = "7z 引擎无输出";

/// 读取宿主物理内存总量（字节）；取不到返回 `None`（不做内存裁剪）
pub(crate) fn host_physical_memory_bytes() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `status` 已按 Win32 规范写入结构体字节长度，传给只写该缓冲区的系统调用。
        unsafe { GlobalMemoryStatusEx(&mut status).ok()? };
        (status.ullTotalPhys > 0).then_some(status.ullTotalPhys)
    }
    #[cfg(target_os = "macos")]
    {
        let mut mem_bytes: u64 = 0;
        let mut mem_len = std::mem::size_of::<u64>();
        // SAFETY: `sysctlbyname` 按 `mem_len` 写入标量 `u64` 物理内存大小，无越界风险。
        let status = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut mem_bytes).cast(),
                &raw mut mem_len,
                std::ptr::null_mut(),
                0,
            )
        };
        (status == 0 && mem_bytes > 0).then_some(mem_bytes)
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `sysconf` 查询只读系统常量，线程安全。
        let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGE_SIZE) };
        if pages > 0 && page_size > 0 {
            (pages as u64).checked_mul(page_size as u64)
        } else {
            None
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// 估算官方 7-Zip LZMA2 压缩每组 2 线程编码块占用的内存（按 7-Zip `-mx=5..9` 字典表 × ~11.5）
fn estimated_lzma2_block_bytes(level: u32) -> u64 {
    match level {
        0..=4 => 0,
        5 => 192 << 20,      // 16 MiB 字典 × ~11.5
        6 | 7 => 384 << 20,  // 32 MiB 字典 × ~11.5
        _ => 768 << 20,      // 64 MiB 字典 × ~11.5（level 8..=9）
    }
}

/// 结合宿主物理内存（24% RAM 预算，保底 2 线程）收敛 7z 线程数，防止多核低内存机器 OOM。
/// `requested_jobs == 0` 保持 0（交引擎自动调度）；`total_ram_bytes == None` 只按硬上限钳制
pub(crate) fn safe_sevenz_threads(
    level: u32,
    requested_jobs: usize,
    total_ram_bytes: Option<u64>,
) -> usize {
    if requested_jobs == 0 {
        return 0;
    }
    let capped = requested_jobs.min(SEVENZ_MAX_THREADS);
    if capped <= SEVENZ_RAM_GUARD_MIN_THREADS {
        return capped;
    }
    let block_bytes = estimated_lzma2_block_bytes(level);
    if block_bytes == 0 {
        return capped;
    }
    let Some(total_ram) = total_ram_bytes else {
        return capped;
    };
    let budget = (total_ram / 100)
        .saturating_mul(SEVENZ_RAM_BUDGET_PCT)
        .max(SEVENZ_RAM_BUDGET_MIN_BYTES);
    let max_blocks = (budget / block_bytes).max(1);
    let max_threads = (max_blocks.saturating_mul(2) as usize).max(SEVENZ_RAM_GUARD_MIN_THREADS);
    capped.min(max_threads)
}

/// 7z 写入管线入口（`compress` 的 7z 分支；`tasks` 已收集并校验）
pub fn compress_sevenz(
    options: &CompressOptions,
    tasks: &[CompressTask],
    log: Logger,
) -> Result<CompressStats, EngineError> {
    if !sevenzcli::available() {
        return Err(EngineError::Message(
            sevenzcli::NEEDS_FULL_BUILD_TEXT.to_string(),
        ));
    }
    if tasks.is_empty() {
        return Err(EngineError::Message(
            "没有可压缩的文件（输入为空或全部被排除）".to_string(),
        ));
    }
    let entry_names = task_entry_names(tasks)?;
    let total_input_bytes: u64 = tasks.iter().map(|task| task.size).sum();
    let absolute_output = gopath::abs(&options.output).unwrap_or_else(|_| options.output.clone());
    let output_path = Path::new(&absolute_output);
    if let Ok(existing_meta) = std::fs::symlink_metadata(output_path)
        && existing_meta.is_dir()
    {
        return Err(EngineError::Message(format!(
            "覆盖旧归档失败: 目标路径是目录: {absolute_output}"
        )));
    }

    // 临时目录基址要在 chdir 之前落实成绝对路径：引擎跑起来之后工作目录就变了，
    // 相对的 `--temp-dir` 再去拼清单文件的路径会指到暂存目录里去
    let temp_base = temp_base_dir(&options.temp_dir);
    let staging = prepare_work_dir(tasks, &temp_base, &log)?;
    // 先写同目录临时 `.7z` 产物，全部校验通过后再原子替换目标文件——
    // 避免 7-Zip 把同名老归档当增量更新，也绝不在压缩失败/取消时摧毁用户原有归档
    let temp_output_path = staging_archive_path(output_path);
    let mut temp_output_guard = RemoveOnDrop::new(temp_output_path.clone());

    // chdir 全程持锁；工作目录、暂存目录、清单文件与临时产物都由守卫在离开时收拾
    let _process_guard = SEVENZ_PROCESS_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let previous_dir = std::env::current_dir().map_err(|io_err| {
        EngineError::Message(format!(
            "读取工作目录失败: {}",
            gopath::go_io_error_text(&io_err)
        ))
    })?;
    std::env::set_current_dir(&staging.work_dir).map_err(|io_err| {
        EngineError::Message(format!(
            "切换工作目录失败: {}",
            gopath::go_path_error_os("chdir", staging.work_dir.as_os_str(), &io_err)
        ))
    })?;
    let _working_dir = WorkingDirGuard {
        previous: previous_dir,
    };
    let stats = run_engine(
        options,
        tasks,
        &temp_output_path,
        &absolute_output,
        &entry_names,
        total_input_bytes,
        &temp_base,
        &log,
    )?;
    replace_output_archive(&temp_output_path, output_path).map_err(|io_err| {
        EngineError::Message(format!(
            "覆盖旧归档失败: {}",
            gopath::go_path_error("rename", &absolute_output, &io_err)
        ))
    })?;
    temp_output_guard.disarm();
    Ok(stats)
}

/// 同目录临时 `.7z` 产物路径（保持 `.7z` 扩展名供官方引擎识别容器格式）
fn staging_archive_path(output_path: &Path) -> PathBuf {
    let parent = output_path
        .parent()
        .filter(|parent_dir| !parent_dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        "{STAGING_ARCHIVE_PREFIX}{}-{:x}.7z",
        std::process::id(),
        nanos_stamp()
    ))
}

/// 将新写好的临时归档替换到正式输出路径：Unix 上 `rename` 原子替换；
/// Windows 上先把旧文件暂移到备份名、替换成功后删除备份，替换失败则回滚旧文件
fn replace_output_archive(temp_output: &Path, final_output: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(temp_output, final_output)
    }
    #[cfg(not(unix))]
    {
        if std::fs::symlink_metadata(final_output).is_err() {
            return std::fs::rename(temp_output, final_output);
        }
        let backup_path = staging_archive_path(final_output);
        std::fs::rename(final_output, &backup_path)?;
        match std::fs::rename(temp_output, final_output) {
            Ok(()) => {
                let _ = std::fs::remove_file(&backup_path);
                Ok(())
            }
            Err(rename_err) => {
                let _ = std::fs::rename(&backup_path, final_output);
                Err(rename_err)
            }
        }
    }
}

/// 调引擎：清单、参数、进度、退出码（写入 `temp_output_path`，统计口径报 `final_output`）
#[allow(clippy::too_many_arguments)]
fn run_engine(
    options: &CompressOptions,
    tasks: &[CompressTask],
    temp_output_path: &Path,
    final_output: &str,
    entry_names: &[String],
    total_input_bytes: u64,
    temp_base: &Path,
    log: &Logger,
) -> Result<CompressStats, EngineError> {
    let listfile_path = temp_base.join(format!(
        "{LISTFILE_PREFIX}{}-{:x}.txt",
        std::process::id(),
        nanos_stamp()
    ));
    let mut list_content = String::new();
    for entry_name in entry_names {
        list_content.push_str(entry_name);
        list_content.push('\n');
    }
    std::fs::write(&listfile_path, list_content).map_err(|io_err| {
        EngineError::Message(format!(
            "写入清单失败: {}",
            gopath::go_path_error_os("write", listfile_path.as_os_str(), &io_err)
        ))
    })?;
    let _listfile = RemoveOnDrop::new(listfile_path.clone());

    if options.password_resolver.is_some() {
        report_log(log, "7z 为整档单密码，逐文件密码表仅对 zip 生效，已忽略");
    }
    if !options.comment.is_empty() {
        report_log(log, "7z 不支持归档注释，已忽略");
    }
    let requested_jobs = options.jobs.min(SEVENZ_MAX_THREADS);
    let guarded_jobs = safe_sevenz_threads(options.level, requested_jobs, host_physical_memory_bytes());
    if requested_jobs > 0 && guarded_jobs < requested_jobs {
        report_log(
            log,
            format!(
                "为避免 7z level {} 内存溢出，已将并发线程从 {} 自动收敛为 {}",
                options.level, requested_jobs, guarded_jobs
            ),
        );
    }
    let temp_output_text = temp_output_path.to_string_lossy().into_owned();
    let args = build_sevenz_args_with_jobs(options, &temp_output_text, &listfile_path, guarded_jobs);
    let c_args: Vec<CString> = args
        .iter()
        .map(|arg| CString::new(arg.as_str()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| EngineError::Message("7z 参数里不能有 NUL 字符".to_string()))?;

    let progress_stop = Arc::new(AtomicBool::new(false));
    let progress_thread = log.as_ref().map(|log_sink| {
        spawn_progress_poller(
            temp_output_text.clone(),
            total_input_bytes,
            Arc::clone(log_sink),
            Arc::clone(&progress_stop),
        )
    });
    let (exit_code, captured_lines) = sevenzcli::run_captured(&c_args);
    progress_stop.store(true, Ordering::SeqCst);
    if let Some(handle) = progress_thread {
        let _ = handle.join();
    }

    if exit_code >= 2 {
        let tail_start = captured_lines.len().saturating_sub(FAILURE_TAIL_LINES);
        let detail = if captured_lines.is_empty() {
            NO_ENGINE_OUTPUT_TEXT.to_string()
        } else {
            captured_lines[tail_start..].join("；")
        };
        return Err(EngineError::Message(format!(
            "7z 引擎失败（退出码 {exit_code}）：{detail}"
        )));
    }
    if exit_code == EXIT_WARNING {
        // 退出码 1 只是警告，但「源文件读不到」在 7z 那里也只是警告：核对归档里的条目名，
        // 少一个都不算成功（Go 在这里照报成功，报的还是收集时的文件数）
        if let Err(mismatch) =
            archive_entry_mismatch(&temp_output_text, &options.password, entry_names)
        {
            return Err(EngineError::Message(format!(
                "7z 引擎失败（退出码 {exit_code}）：{mismatch}"
            )));
        }
        report_log(log, "7z 完成（带警告，详见上方 stderr 输出）");
    }
    Ok(CompressStats {
        archive: final_output.to_string(),
        file_count: tasks.len(),
        size_bytes: output_size(&temp_output_text)?,
    })
}

/// 拼装传给官方 7-Zip 引擎的命令行参数：
/// - `-t7z`：显式指定 7z 格式；
/// - `-spd`：清单条目按字面量处理（文件名里的 `*` `?` 不当通配符展开）；
/// - `-scsUTF-8` / `-sccUTF-8`：清单与 stderr 均用 UTF-8，防 Windows OEM 乱码；
/// - `-mmt=`：`resolved_jobs > 0` 时透传线程数（上限 64），`0` 交给引擎自动调度
fn build_sevenz_args_with_jobs(
    options: &CompressOptions,
    output_path: &str,
    listfile_path: &Path,
    resolved_jobs: usize,
) -> Vec<String> {
    let mut args: Vec<String> = [
        "a",
        "-t7z",
        "-bd",
        "-bso0",
        "-y",
        "-spd",
        "-scsUTF-8",
        "-sccUTF-8",
    ]
    .map(String::from)
    .to_vec();
    args.push(format!("-mx={}", options.level));
    if resolved_jobs > 0 {
        args.push(format!("-mmt={}", resolved_jobs.min(SEVENZ_MAX_THREADS)));
    }
    if !options.password.is_empty() {
        args.push(format!("-p{}", options.password));
        args.push("-mhe=on".to_string());
    }
    args.push(output_path.to_string());
    args.push(format!("@{}", listfile_path.to_string_lossy()));
    args
}

#[cfg(test)]
fn build_sevenz_args(
    options: &CompressOptions,
    absolute_output: &str,
    listfile_path: &Path,
) -> Vec<String> {
    build_sevenz_args_with_jobs(
        options,
        absolute_output,
        listfile_path,
        options.jobs.min(SEVENZ_MAX_THREADS),
    )
}

/// 归档里的条目名与清单对不对得上（引擎报了警告时才调）
fn archive_entry_mismatch(
    absolute_output: &str,
    password: &str,
    entry_names: &[String],
) -> Result<(), String> {
    let listing = super::list_archive(absolute_output, password)
        .map_err(|list_err| format!("无法核对归档内容：{list_err}"))?;
    let mut actual: Vec<String> = listing
        .entries
        .iter()
        .filter(|entry| !entry.is_dir)
        // 引擎在 Windows 上按系统分隔符存名：归一成 `/` 再和清单比
        .map(|entry| {
            String::from_utf8_lossy(&super::common::to_slash_name(&entry.name)).into_owned()
        })
        .collect();
    let mut expected = entry_names.to_vec();
    actual.sort();
    expected.sort();
    let missing: Vec<&str> = expected
        .iter()
        .map(String::as_str)
        .filter(|name| actual.iter().all(|actual_name| actual_name != name))
        .collect();
    let unexpected: Vec<&str> = actual
        .iter()
        .map(String::as_str)
        .filter(|name| expected.iter().all(|expected_name| expected_name != name))
        .collect();
    if missing.is_empty() && unexpected.is_empty() {
        return Ok(());
    }
    Err(format!(
        "有源文件没能打进去（归档里缺: {}；多出: {}）",
        missing.join(", "),
        unexpected.join(", ")
    ))
}

/// 清单里的条目名：非 UTF-8 的名字 7z 按字节存会乱，动工前点名报错
fn task_entry_names(tasks: &[CompressTask]) -> Result<Vec<String>, EngineError> {
    tasks
        .iter()
        .map(|task| match task.entry_name.as_str() {
            Some(name) => Ok(name.to_string()),
            None => Err(EngineError::Message(format!(
                "文件名不是有效 UTF-8，无法写入 7z: {}",
                gotext::quote_bytes(task.entry_name.as_bytes())
            ))),
        })
        .collect()
}

/// 临时目录基址的绝对路径：`--temp-dir`（空 = 系统临时目录）。只在 chdir 之前调用——
/// 相对路径按当时的工作目录落实
fn temp_base_dir(temp_dir: &str) -> PathBuf {
    let trimmed = temp_dir.trim();
    if trimmed.is_empty() {
        std::env::temp_dir()
    } else {
        gopath::abs(trimmed)
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(trimmed))
    }
}

/// 纳秒时间戳的十六进制（给临时文件名去重）
fn nanos_stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_nanos())
}

/// 进度线程：每 5 秒看一眼归档体积（7z 非 tty 零进度输出）
fn spawn_progress_poller(
    output_path: String,
    total_input_bytes: u64,
    log_sink: LogSink,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut next_tick = Instant::now() + PROGRESS_POLL_INTERVAL;
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(PROGRESS_POLL_SLICE);
            if Instant::now() < next_tick {
                continue;
            }
            next_tick += PROGRESS_POLL_INTERVAL;
            if let Ok(metadata) = std::fs::metadata(&output_path) {
                crate::contract::emit_log(
                    log_sink.as_ref(),
                    format!(
                        "压缩中 已写 {}（输入共 {}）",
                        format_bytes(metadata.len() as i64),
                        format_bytes(total_input_bytes as i64)
                    ),
                );
            }
        }
    })
}

/// 工作目录：快路径 = 条目的公共基目录；散装多根 = 暂存目录（硬链接克隆整棵目标树）
struct Staging {
    work_dir: PathBuf,
    /// 有值 = 这是暂存目录，离开时删掉
    cleanup: Option<PathBuf>,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(cleanup) = &self.cleanup {
            let _ = std::fs::remove_dir_all(cleanup);
        }
    }
}

/// 为 `@listfile` 选定工作目录：存在公共基目录 B 使每个条目的「源路径去掉 /条目名 尾巴」
/// 都是 B（单目录输入、同目录散文件都是此形态）——直接 chdir(B)，零拷贝；否则暂存
fn prepare_work_dir(
    tasks: &[CompressTask],
    temp_base: &Path,
    log: &Logger,
) -> Result<Staging, EngineError> {
    if let Some(common_base) = common_base_dir(tasks) {
        return Ok(Staging {
            work_dir: common_base,
            cleanup: None,
        });
    }
    report_log(log, "输入为散装多根，已建暂存目录对齐条目名");
    let stage_root = temp_base.join(format!(
        "{STAGING_DIR_PREFIX}{}-{:x}",
        std::process::id(),
        nanos_stamp()
    ));
    if let Err(mkdir_err) = gopath::mkdir_all_os(stage_root.as_os_str(), DIRECTORY_MODE) {
        return Err(EngineError::Message(format!(
            "创建暂存目录失败: {mkdir_err}"
        )));
    }
    let staging = Staging {
        work_dir: stage_root.clone(),
        cleanup: Some(stage_root.clone()),
    };
    for task in tasks {
        let target_path = stage_root.join(bytes_to_os_string(task.entry_name.as_bytes()));
        if let Err(mkdir_err) = gopath::mkdir_all_os(
            target_path.parent().unwrap_or(Path::new(".")).as_os_str(),
            DIRECTORY_MODE,
        ) {
            return Err(mkdir_err.into());
        }
        // 硬链接零拷贝（同卷常态）；跨设备回退拷贝
        if std::fs::hard_link(&task.source_path, &target_path).is_ok() {
            continue;
        }
        copy_to_stage(Path::new(&task.source_path), &target_path).map_err(|io_err| {
            EngineError::Message(format!(
                "写入暂存目录失败: {}",
                gopath::go_path_error_os("write", target_path.as_os_str(), &io_err)
            ))
        })?;
    }
    Ok(staging)
}

/// 条目的公共基目录（所有条目的源路径都是「基目录<分隔符>条目名」）
fn common_base_dir(tasks: &[CompressTask]) -> Option<PathBuf> {
    let first_source = os_str_to_bytes(tasks[0].source_path.as_os_str());
    // 快路径基目录 = 从首条目反推：源路径去掉「<分隔符>条目名」尾巴
    let base = strip_entry_suffix(first_source.as_bytes(), tasks[0].entry_name.as_bytes())?;
    if base.is_empty() {
        return None;
    }
    let all_share_base = tasks.iter().all(|task| {
        let source = os_str_to_bytes(task.source_path.as_os_str());
        strip_entry_suffix(source.as_bytes(), task.entry_name.as_bytes()) == Some(base)
    });
    all_share_base.then(|| PathBuf::from(bytes_to_os_string(base)))
}

/// 源路径去掉「<分隔符>条目名」的尾巴；分隔符认 `/`，Windows 上还认 `\`（收集器拼路径用的是系统分隔符，
/// 嵌套子目录里的条目名也用 `/` 而源路径用 `\`，需要逐字节按分隔符等价比较）。
/// 去掉分隔符后只剩盘符（`C:`）时把分隔符留着——那是盘根 `C:\`，`chdir("C:")` 的含义不一样
fn strip_entry_suffix<'a>(source: &'a [u8], entry_name: &[u8]) -> Option<&'a [u8]> {
    let prefix_len = source.len().checked_sub(entry_name.len())?;
    let (without_name, tail) = source.split_at(prefix_len);
    let tail_matches = tail
        .iter()
        .zip(entry_name.iter())
        .all(|(&source_byte, &entry_byte)| {
            source_byte == entry_byte || (cfg!(windows) && entry_byte == b'/' && source_byte == b'\\')
        });
    if !tail_matches {
        return None;
    }
    let (separator, base) = without_name.split_last()?;
    if !is_path_separator(*separator) {
        return None;
    }
    if cfg!(windows) && base.ends_with(b":") {
        return Some(without_name);
    }
    Some(base)
}

/// 路径分隔符的字节：`/` 恒是；`\` 只在 Windows 上是（Unix 上它是文件名里的普通字符）
fn is_path_separator(byte: u8) -> bool {
    byte == b'/' || (cfg!(windows) && byte == b'\\')
}

/// 暂存兜底拷贝（硬链接不可用时的跨设备路径）
fn copy_to_stage(source_path: &Path, target_path: &Path) -> std::io::Result<()> {
    let mut source_file = std::fs::File::open(source_path)?;
    let mut target_file = std::fs::File::create(target_path)?;
    std::io::copy(&mut source_file, &mut target_file)?;
    target_file.flush()
}

/// 工作目录守卫：离开时切回原目录
struct WorkingDirGuard {
    previous: PathBuf,
}

impl Drop for WorkingDirGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.previous);
    }
}

/// 文件守卫：离开时删掉；已成功移交给正式路径后可解除清理
struct RemoveOnDrop(Option<PathBuf>);

impl RemoveOnDrop {
    fn new(path: PathBuf) -> Self {
        RemoveOnDrop(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::gostr::GoStr;

    fn task(source: &str, entry_name: &str) -> CompressTask {
        CompressTask {
            source_path: source.into(),
            entry_name: GoStr::from(entry_name),
            size: 0,
            perm: 0o644,
            modified: std::time::SystemTime::UNIX_EPOCH,
            is_symlink: false,
            is_irregular: false,
        }
    }

    /// 公共基目录的判定
    #[test]
    fn common_base_dir_detection() {
        let single = [
            task("/data/proj/src/a.txt", "src/a.txt"),
            task("/data/proj/src/b/c.txt", "src/b/c.txt"),
        ];
        assert_eq!(common_base_dir(&single), Some(PathBuf::from("/data/proj")));
        let scattered = [
            task("/data/a.txt", "a.txt"),
            task("/elsewhere/b.txt", "b.txt"),
        ];
        assert_eq!(common_base_dir(&scattered), None);
        // 源路径不是以「/条目名」收尾（名字对不上）
        assert_eq!(common_base_dir(&[task("/data/a.txt", "x.txt")]), None);
        // 根目录下的文件：基目录会是空串，不算快路径
        assert_eq!(common_base_dir(&[task("/a.txt", "a.txt")]), None);
        // Windows：收集器拼路径用 `\`，条目名仍是 `/`；两种分隔符混写也认
        if cfg!(windows) {
            let native = [
                task(r"C:\data\proj\src\a.txt", "src/a.txt"),
                task(r"C:\data\proj\b\c.txt", "b/c.txt"),
            ];
            assert_eq!(common_base_dir(&native), Some(PathBuf::from(r"C:\data\proj")));
            assert_eq!(
                common_base_dir(&[task("D:/x/proj\\a.txt", "a.txt")]),
                Some(PathBuf::from("D:/x/proj"))
            );
            // 盘根下的文件：基目录是盘根 `C:\`，不是 `C:`（chdir("C:") 的含义不一样）
            assert_eq!(
                common_base_dir(&[task(r"C:\a.txt", "a.txt")]),
                Some(PathBuf::from(r"C:\"))
            );
            assert_eq!(common_base_dir(&[task(r"C:\a.txt", "x.txt")]), None);
        } else {
            // Unix 上 `\` 是文件名里的普通字符，不当分隔符
            assert_eq!(common_base_dir(&[task(r"/data/proj\a.txt", "a.txt")]), None);
        }
    }

    /// 清单条目名：非 UTF-8 的名字点名报错
    #[test]
    fn entry_names_reject_invalid_utf8() {
        let bad = CompressTask {
            entry_name: GoStr::from_bytes(vec![0xff, b'.', b't', b'x', b't']),
            ..task("/data/x.txt", "x.txt")
        };
        let failure = task_entry_names(&[bad]).unwrap_err();
        assert_eq!(
            failure,
            EngineError::Message("文件名不是有效 UTF-8，无法写入 7z: \"\\xff.txt\"".to_string())
        );
        assert_eq!(
            task_entry_names(&[task("/data/x.txt", "目录/x.txt")]).unwrap(),
            vec!["目录/x.txt".to_string()]
        );
    }

    /// `-mmt=` 透传：jobs == 0 省略让引擎自动调度，1..=64 原样透传，超出上限截断至 64
    #[test]
    fn build_args_forwards_jobs_as_mmt() {
        let base_options = CompressOptions {
            inputs: vec!["in".to_string()],
            output: "out.7z".to_string(),
            excludes: Vec::new(),
            level: 5,
            jobs: 0,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        };
        let listfile = Path::new("list.txt");

        let auto_args = build_sevenz_args(&base_options, "out.7z", listfile);
        assert!(
            !auto_args.iter().any(|arg| arg.starts_with("-mmt=")),
            "{auto_args:?}"
        );
        assert!(auto_args.iter().any(|arg| arg == "-mx=5"));

        let bounded_options = CompressOptions {
            jobs: 4,
            password: "secret".to_string(),
            ..base_options.clone()
        };
        let bounded_args = build_sevenz_args(&bounded_options, "out.7z", listfile);
        assert!(bounded_args.iter().any(|arg| arg == "-mmt=4"), "{bounded_args:?}");
        assert!(bounded_args.iter().any(|arg| arg == "-mhe=on"), "{bounded_args:?}");

        let capped_options = CompressOptions {
            jobs: 128,
            ..base_options
        };
        let capped_args = build_sevenz_args(&capped_options, "out.7z", listfile);
        assert!(
            capped_args.iter().any(|arg| arg == "-mmt=64"),
            "{capped_args:?}"
        );
    }

    /// 物理内存护栏：低内存机器高压档自动收敛 `-mmt=`（保底 2 线程），低档位与高内存保持原值
    #[test]
    fn safe_sevenz_threads_respects_physical_ram_guardrail() {
        let gib = 1u64 << 30;
        // 0 保持自动调度
        assert_eq!(safe_sevenz_threads(9, 0, Some(4 * gib)), 0);
        // 低档位（level 0..=4）小字典不裁剪
        assert_eq!(safe_sevenz_threads(4, 32, Some(4 * gib)), 32);
        // 8 GiB 机器（24% ≈ 1.92 GiB）跑 level 9（768 MiB / 2 线程）→ 收敛到 4 线程
        assert_eq!(safe_sevenz_threads(9, 32, Some(8 * gib)), 4);
        // 4 GiB 机器跑 level 9 → 保底 2 线程
        assert_eq!(safe_sevenz_threads(9, 16, Some(4 * gib)), 2);
        // 64 GiB 机器（24% ≈ 15.36 GiB）跑 level 6（384 MiB / 2 线程）→ 32 线程不裁剪
        assert_eq!(safe_sevenz_threads(6, 32, Some(64 * gib)), 32);
        // 宿主内存查询应返回有效正数（Windows / macOS / Linux）
        assert!(host_physical_memory_bytes().is_some_and(|ram| ram >= (128 << 20)));
    }
}
