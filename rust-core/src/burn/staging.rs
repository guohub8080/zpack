//! 光盘刻录的网络源本机暂存保护：
//! - 现成镜像（`.iso` / `.img` / `.bin`）位于 SMB / NFS / GVFS 等网络共享时，先带进度与取消检查流式缓存到
//!   本机临时目录，再喂给各平台刻录引擎（IMAPI2 / `hdiutil` / `xorriso`），刻完或失败立即自动删除；
//! - 全平台数据刻录与多区段续刻（`master_image` / `burn_append`）的输入若含网络共享路径，同样仅把网络路径暂存到
//!   本机临时子目录（本地输入原位直读不浪费空间），既彻底杜绝刻录途中 Wi-Fi / SMB 抖动断流废盘，
//!   也一并规避 Linux `fuse.gvfsd-fuse` 虚拟 inode 导致 `hadris` 误判硬链接环以及 `sudo xorriso`（UID 0）
//!   访问用户私有 GVFS FUSE 挂载点触发 `Permission denied` 的内核限制。

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::Log;
use crate::archive::cancel;
use crate::archive::common::{format_bytes, format_duration_secs, render_progress_bar};
use crate::contract::gopath;

/// 流式缓存单次读写块大小（1 MiB，兼顾局域网 SMB2/3 大块吞吐与取消响应速度）
const STAGE_COPY_CHUNK_BYTES: usize = 1024 * 1024;

/// 暂存进度日志间隔（与镜像制作保持一致）
const STAGE_PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// 进度条字符宽度
const STAGE_PROGRESS_BAR_WIDTH: usize = 30;

/// 临时目录权限位
const STAGE_TEMP_DIR_MODE: u32 = 0o755;

/// 暂存普通文件权限位（确保 Linux 下走 `sudo -n xorriso` 时 root 亦可读取）
#[cfg(unix)]
const STAGE_TEMP_FILE_MODE: u32 = 0o644;

/// 暂存现成镜像文件名前缀
const STAGE_IMAGE_PREFIX: &str = "zpack-burn-netimg-";

/// 暂存数据刻录/续刻目录名前缀
const STAGE_DATA_DIR_PREFIX: &str = "zpack-burn-netdir-";

/// 同名规避最大尝试次数
const STAGE_MAX_ATTEMPTS: u32 = 100;

/// 本机暂存的单个镜像文件（RAII：离开作用域自动删除）
#[derive(Debug)]
pub(super) struct StagedImageFile {
    path: PathBuf,
}

impl StagedImageFile {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagedImageFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 本机暂存的数据刻录 / 多区段续刻输入集合（RAII：离开作用域自动递归删除暂存目录）
#[derive(Debug)]
pub(super) struct StagedDataInputs {
    /// 替换了网络路径后的输入列表（本地输入保持原路径，网络输入指向本机暂存副本且保留原末段名）
    pub(super) resolved_inputs: Vec<String>,
    stage_root: Option<PathBuf>,
}

impl Drop for StagedDataInputs {
    fn drop(&mut self) {
        if let Some(root) = &self.stage_root {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

/// 解析临时目录基址（空串 = 系统临时目录）并确保目录已存在
fn ensure_temp_base(temp_dir: &str) -> Result<PathBuf, String> {
    let trimmed = temp_dir.trim();
    if trimmed.is_empty() {
        return Ok(std::env::temp_dir());
    }
    let resolved = match gopath::resolve_smb_uri(trimmed)? {
        Some(mapped) => mapped,
        None => trimmed.to_string(),
    };
    gopath::mkdir_all(&resolved, STAGE_TEMP_DIR_MODE)
        .map_err(|mkdir_err| format!("无法创建临时目录: {mkdir_err}"))?;
    Ok(PathBuf::from(resolved))
}

/// 将位于网络共享的现成光盘镜像（`.iso` / `.img` / `.bin`）完整缓存到本机临时目录
pub(super) fn stage_network_image(
    source_image: &Path,
    total_bytes: u64,
    temp_dir: &str,
    log: &Log,
) -> Result<StagedImageFile, String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    let base_dir = ensure_temp_base(temp_dir)?;
    let ext = source_image
        .extension()
        .and_then(|raw| raw.to_str())
        .filter(|raw| !raw.is_empty())
        .unwrap_or("iso");

    crate::contract::emit_log(
        log.as_ref(),
        format!(
            "检测到镜像位于网络共享，先缓存到本机临时目录以防刻录断流废盘（{}）…",
            format_bytes(total_bytes as i64)
        ),
    );

    let (staged_path, mut dest_file) = create_unique_stage_file(&base_dir, ext)?;
    let guard = StagedImageFile { path: staged_path };

    let mut src_file = File::open(source_image).map_err(|open_err| {
        format!(
            "读取网络镜像失败 {}: {}",
            source_image.display(),
            gopath::go_io_error_text(&open_err)
        )
    })?;

    let mut tracker = CopyProgressTracker::new("缓存镜像中", total_bytes, log);
    copy_stream_with_cancel(&mut src_file, &mut dest_file, source_image, guard.path(), &mut tracker)?;
    dest_file.flush().map_err(|flush_err| {
        format!(
            "刷新本机缓存镜像失败 {}: {}",
            guard.path().display(),
            gopath::go_io_error_text(&flush_err)
        )
    })?;

    #[cfg(unix)]
    let _ = std::fs::set_permissions(
        guard.path(),
        std::fs::Permissions::from_mode(STAGE_TEMP_FILE_MODE),
    );

    Ok(guard)
}

/// 为全平台数据刻录与多区段续刻按需暂存网络输入：
/// - 若全部输入都在本机磁盘，零拷贝原样返回；
/// - 若存在网络路径（SMB / CIFS / NFS / Linux GVFS FUSE），仅将网络输入拷入
///   `<temp>/zpack-burn-netdir-<pid>-<n>/slot-<idx>/<原名>`，并在开拷前校验单文件 `> 4 GiB` 与光盘 UDF 支持。
pub(super) fn stage_data_inputs_if_needed(
    inputs: &[String],
    supports_large_files: bool,
    single_file_limit: u64,
    temp_dir: &str,
    log: &Log,
) -> Result<StagedDataInputs, String> {
    let network_flags: Vec<bool> = inputs
        .iter()
        .map(|item| gopath::is_network_path_str(item))
        .collect();
    if !network_flags.iter().any(|&flag| flag) {
        return Ok(StagedDataInputs {
            resolved_inputs: inputs.to_vec(),
            stage_root: None,
        });
    }
    stage_selected_inputs(
        inputs,
        &network_flags,
        supports_large_files,
        single_file_limit,
        temp_dir,
        log,
    )
}

fn stage_selected_inputs(
    inputs: &[String],
    network_flags: &[bool],
    supports_large_files: bool,
    single_file_limit: u64,
    temp_dir: &str,
    log: &Log,
) -> Result<StagedDataInputs, String> {
    // 第一遍扫描统计需要拉取的网络文件总字节，并提前拦截超 4 GiB 且无 UDF 的单文件
    let mut total_bytes: u64 = 0;
    let mut total_files: usize = 0;
    for (idx, input) in inputs.iter().enumerate() {
        if !network_flags.get(idx).copied().unwrap_or(false) {
            continue;
        }
        scan_tree_bytes(
            Path::new(input),
            supports_large_files,
            single_file_limit,
            &mut total_bytes,
            &mut total_files,
        )?;
    }

    let base_dir = ensure_temp_base(temp_dir)?;
    let stage_root = create_unique_stage_dir(&base_dir)?;
    let mut guard = StagedDataInputs {
        resolved_inputs: Vec::with_capacity(inputs.len()),
        stage_root: Some(stage_root.clone()),
    };

    crate::contract::emit_log(
        log.as_ref(),
        format!(
            "检测到待刻录内容含网络共享文件（共 {} 个文件，{}），先缓存到本机临时目录以防断流废盘…",
            total_files,
            format_bytes(total_bytes as i64)
        ),
    );

    let mut tracker = CopyProgressTracker::new("缓存网络文件中", total_bytes, log);

    for (idx, input) in inputs.iter().enumerate() {
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        if !network_flags.get(idx).copied().unwrap_or(false) {
            guard.resolved_inputs.push(input.clone());
            continue;
        }
        let slot_dir = stage_root.join(format!("slot-{idx}"));
        std::fs::create_dir_all(&slot_dir).map_err(|mkdir_err| {
            format!(
                "创建暂存子目录失败 {}: {}",
                slot_dir.display(),
                gopath::go_io_error_text(&mkdir_err)
            )
        })?;
        #[cfg(unix)]
        let _ = std::fs::set_permissions(
            &slot_dir,
            std::fs::Permissions::from_mode(STAGE_TEMP_DIR_MODE),
        );
        let leaf_name = safe_stage_leaf_name(input, idx);
        let staged_target = slot_dir.join(leaf_name);
        let source_path = Path::new(input);
        let metadata = std::fs::metadata(source_path).map_err(|stat_err| {
            format!(
                "读取网络输入失败 {}: {}",
                source_path.display(),
                gopath::go_io_error_text(&stat_err)
            )
        })?;
        if metadata.is_dir() {
            copy_dir_recursive(source_path, &staged_target, &mut tracker)?;
        } else {
            copy_single_file(source_path, &staged_target, &mut tracker)?;
        }
        guard
            .resolved_inputs
            .push(staged_target.to_string_lossy().into_owned());
    }

    Ok(guard)
}

fn safe_stage_leaf_name(input: &str, fallback_idx: usize) -> String {
    if let Some(gvfs_share) = gopath::gvfs_share_name(input)
        && !gvfs_share.is_empty()
    {
        return gvfs_share;
    }
    let raw_base = gopath::base(input);
    if raw_base.is_empty() || raw_base == "." || raw_base == "/" || raw_base == "\\" {
        if let Some(share_name) = gopath::unc_share_name(input) {
            return share_name.to_string();
        }
        return format!("share-{fallback_idx}");
    }
    raw_base
}

fn scan_tree_bytes(
    root: &Path,
    supports_large_files: bool,
    single_file_limit: u64,
    total_bytes: &mut u64,
    total_files: &mut usize,
) -> Result<(), String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    let metadata = std::fs::metadata(root).map_err(|stat_err| {
        format!(
            "读取网络文件信息失败 {}: {}",
            root.display(),
            gopath::go_io_error_text(&stat_err)
        )
    })?;
    if metadata.is_file() {
        let len = metadata.len();
        if len > single_file_limit && !supports_large_files {
            let name = root
                .file_name()
                .map(|os| os.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            return Err(format!(
                "文件 {}（{}）超过 4 GiB，当前可追加光盘的原有区段不含 UDF，无法直接追加超大单文件；请使用空白光盘刻录（会自动启用 ISO + UDF 桥）",
                name,
                format_bytes(len as i64)
            ));
        }
        *total_bytes = total_bytes.saturating_add(len);
        *total_files += 1;
        return Ok(());
    }
    if !metadata.is_dir() {
        return Ok(());
    }
    let entries = std::fs::read_dir(root).map_err(|read_err| {
        format!(
            "读取网络目录失败 {}: {}",
            root.display(),
            gopath::go_io_error_text(&read_err)
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|entry_err| {
            format!(
                "读取网络目录项失败 {}: {}",
                root.display(),
                gopath::go_io_error_text(&entry_err)
            )
        })?;
        let file_type = entry.file_type().map_err(|type_err| {
            format!(
                "读取网络目录项类型失败 {}: {}",
                entry.path().display(),
                gopath::go_io_error_text(&type_err)
            )
        })?;
        if file_type.is_symlink() {
            continue;
        }
        scan_tree_bytes(
            &entry.path(),
            supports_large_files,
            single_file_limit,
            total_bytes,
            total_files,
        )?;
    }
    Ok(())
}

fn copy_dir_recursive(
    source_dir: &Path,
    target_dir: &Path,
    tracker: &mut CopyProgressTracker<'_>,
) -> Result<(), String> {
    std::fs::create_dir_all(target_dir).map_err(|mkdir_err| {
        format!(
            "创建暂存目录失败 {}: {}",
            target_dir.display(),
            gopath::go_io_error_text(&mkdir_err)
        )
    })?;
    #[cfg(unix)]
    let _ = std::fs::set_permissions(
        target_dir,
        std::fs::Permissions::from_mode(STAGE_TEMP_DIR_MODE),
    );
    let entries = std::fs::read_dir(source_dir).map_err(|read_err| {
        format!(
            "读取网络目录失败 {}: {}",
            source_dir.display(),
            gopath::go_io_error_text(&read_err)
        )
    })?;
    for entry in entries {
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        let entry = entry.map_err(|entry_err| {
            format!(
                "读取网络目录项失败 {}: {}",
                source_dir.display(),
                gopath::go_io_error_text(&entry_err)
            )
        })?;
        let file_type = entry.file_type().map_err(|type_err| {
            format!(
                "读取网络目录项类型失败 {}: {}",
                entry.path().display(),
                gopath::go_io_error_text(&type_err)
            )
        })?;
        if file_type.is_symlink() {
            continue;
        }
        let dest_child = target_dir.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_child, tracker)?;
        } else if file_type.is_file() {
            copy_single_file(&entry.path(), &dest_child, tracker)?;
        }
    }
    Ok(())
}

fn copy_single_file(
    source_file: &Path,
    target_file: &Path,
    tracker: &mut CopyProgressTracker<'_>,
) -> Result<(), String> {
    let mut reader = File::open(source_file).map_err(|open_err| {
        format!(
            "打开网络文件失败 {}: {}",
            source_file.display(),
            gopath::go_io_error_text(&open_err)
        )
    })?;
    let mut writer = File::create(target_file).map_err(|create_err| {
        format!(
            "创建本机暂存文件失败 {}: {}",
            target_file.display(),
            gopath::go_io_error_text(&create_err)
        )
    })?;
    copy_stream_with_cancel(&mut reader, &mut writer, source_file, target_file, tracker)?;
    writer.flush().map_err(|flush_err| {
        format!(
            "写入本机暂存文件失败 {}: {}",
            target_file.display(),
            gopath::go_io_error_text(&flush_err)
        )
    })?;
    #[cfg(unix)]
    let _ = std::fs::set_permissions(
        target_file,
        std::fs::Permissions::from_mode(STAGE_TEMP_FILE_MODE),
    );
    Ok(())
}

fn create_unique_stage_file(base_dir: &Path, ext: &str) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    for attempt in 0..STAGE_MAX_ATTEMPTS {
        let candidate = base_dir.join(format!("{STAGE_IMAGE_PREFIX}{pid}-{attempt}.{ext}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(io_err) => {
                return Err(format!(
                    "创建本机缓存镜像失败 {}: {}",
                    candidate.display(),
                    gopath::go_io_error_text(&io_err)
                ));
            }
        }
    }
    Err("创建本机缓存镜像失败: 临时文件名均已被占用".to_string())
}

fn create_unique_stage_dir(base_dir: &Path) -> Result<PathBuf, String> {
    let pid = std::process::id();
    for attempt in 0..STAGE_MAX_ATTEMPTS {
        let candidate = base_dir.join(format!("{STAGE_DATA_DIR_PREFIX}{pid}-{attempt}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                #[cfg(unix)]
                let _ = std::fs::set_permissions(
                    &candidate,
                    std::fs::Permissions::from_mode(STAGE_TEMP_DIR_MODE),
                );
                return Ok(candidate);
            }
            Err(io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(io_err) => {
                return Err(format!(
                    "创建本机暂存目录失败 {}: {}",
                    candidate.display(),
                    gopath::go_io_error_text(&io_err)
                ));
            }
        }
    }
    Err("创建本机暂存目录失败: 临时目录名均已被占用".to_string())
}

struct CopyProgressTracker<'a> {
    label: &'a str,
    total_bytes: u64,
    copied_bytes: u64,
    started_at: Instant,
    next_tick: Instant,
    log: &'a Log,
}

impl<'a> CopyProgressTracker<'a> {
    fn new(label: &'a str, total_bytes: u64, log: &'a Log) -> Self {
        let now = Instant::now();
        Self {
            label,
            total_bytes,
            copied_bytes: 0,
            started_at: now,
            next_tick: now + STAGE_PROGRESS_INTERVAL,
            log,
        }
    }

    fn advance(&mut self, delta: usize) {
        self.copied_bytes = self.copied_bytes.saturating_add(delta as u64);
        let now = Instant::now();
        if self.total_bytes > 0 && now >= self.next_tick {
            let percent = (self.copied_bytes as f64 / self.total_bytes as f64 * 100.0).min(100.0);
            let elapsed = now.duration_since(self.started_at).as_secs_f64();
            let speed = if elapsed > 0.0 {
                self.copied_bytes as f64 / elapsed
            } else {
                0.0
            };
            let remaining = if speed > 0.0 {
                format_duration_secs(
                    self.total_bytes.saturating_sub(self.copied_bytes) as f64 / speed,
                )
            } else {
                "--".to_string()
            };
            crate::contract::emit_log(
                self.log.as_ref(),
                format!(
                    "{} {} {percent:.1}% | {}/{} | {}/s | 剩余 {remaining}",
                    self.label,
                    render_progress_bar(percent / 100.0, STAGE_PROGRESS_BAR_WIDTH),
                    format_bytes(self.copied_bytes as i64),
                    format_bytes(self.total_bytes as i64),
                    format_bytes(speed as i64),
                ),
            );
            self.next_tick = now + STAGE_PROGRESS_INTERVAL;
        }
    }
}

fn copy_stream_with_cancel(
    reader: &mut File,
    writer: &mut File,
    source_path: &Path,
    dest_path: &Path,
    tracker: &mut CopyProgressTracker<'_>,
) -> Result<(), String> {
    let mut buffer = vec![0u8; STAGE_COPY_CHUNK_BYTES];
    loop {
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        let read_count = reader.read(&mut buffer).map_err(|read_err| {
            format!(
                "读取网络文件失败 {}: {}",
                source_path.display(),
                gopath::go_io_error_text(&read_err)
            )
        })?;
        if read_count == 0 {
            break;
        }
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        writer.write_all(&buffer[..read_count]).map_err(|write_err| {
            format!(
                "写入本机缓存失败 {}: {}",
                dest_path.display(),
                gopath::go_io_error_text(&write_err)
            )
        })?;
        tracker.advance(read_count);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn stage_network_image_copies_bytes_and_cleans_up_on_drop() {
        let scratch = std::env::temp_dir().join(format!(
            "zpack-burn-stage-img-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(scratch.join("remote")).expect("建源目录");
        std::fs::create_dir_all(scratch.join("temp")).expect("建临时目录");

        let remote_iso = scratch.join("remote/disc.iso");
        let payload = b"ISO9660-TEST-PAYLOAD-0123456789";
        std::fs::write(&remote_iso, payload).expect("写测试镜像");

        let logs = Arc::new(Mutex::new(Vec::new()));
        let log_sink = Arc::clone(&logs);
        let log: Log = Arc::new(move |line| {
            log_sink.lock().expect("日志锁").push(line.message.clone());
        });

        let staged_path_recorded: PathBuf;
        {
            let staged = stage_network_image(
                &remote_iso,
                payload.len() as u64,
                &scratch.join("temp").to_string_lossy(),
                &log,
            )
            .expect("应成功缓存镜像");
            staged_path_recorded = staged.path().to_path_buf();
            assert!(staged_path_recorded.exists());
            assert_eq!(
                std::fs::read(&staged_path_recorded).expect("读缓存镜像"),
                payload
            );
        }
        assert!(
            !staged_path_recorded.exists(),
            "离开作用域应自动清理本机缓存镜像"
        );
        assert!(
            logs.lock()
                .expect("日志锁")
                .iter()
                .any(|msg| msg.contains("先缓存到本机临时目录")),
            "应记录网络缓存提示日志"
        );

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn stage_selected_inputs_preserves_names_and_leaves_local_paths_untouched() {
        let scratch = std::env::temp_dir().join(format!(
            "zpack-burn-stage-tree-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        let remote_dir = scratch.join("remote/photos");
        let local_file = scratch.join("local.txt");
        let temp_dir = scratch.join("temp");
        std::fs::create_dir_all(remote_dir.join("2026")).expect("建远端目录");
        std::fs::create_dir_all(&temp_dir).expect("建临时目录");
        std::fs::write(remote_dir.join("2026/pic.jpg"), b"jpeg-bytes").expect("写远端文件");
        std::fs::write(&local_file, b"local-bytes").expect("写本地文件");

        let inputs = vec![
            remote_dir.to_string_lossy().into_owned(),
            local_file.to_string_lossy().into_owned(),
        ];
        let log: Log = Arc::new(|_| {});

        let stage_dir_recorded: PathBuf;
        {
            let staged = stage_selected_inputs(
                &inputs,
                &[true, false],
                false,
                1024 * 1024,
                &temp_dir.to_string_lossy(),
                &log,
            )
            .expect("应成功暂存混合输入");
            assert_eq!(staged.resolved_inputs.len(), 2);
            assert_eq!(
                staged.resolved_inputs[1],
                local_file.to_string_lossy().as_ref(),
                "本地输入应保持原路径零拷贝"
            );
            let staged_photos = PathBuf::from(&staged.resolved_inputs[0]);
            assert_eq!(
                staged_photos.file_name().and_then(|os| os.to_str()),
                Some("photos"),
                "暂存目录必须保留原顶层名以维持光盘目录结构"
            );
            assert_eq!(
                std::fs::read(staged_photos.join("2026/pic.jpg")).expect("读暂存子文件"),
                b"jpeg-bytes"
            );
            stage_dir_recorded = staged.stage_root.clone().expect("应存在暂存根目录");
            assert!(stage_dir_recorded.exists());
        }
        assert!(!stage_dir_recorded.exists(), "离开作用域应自动清理暂存目录");

        // 超过单文件限制且无 UDF 时应提前拦截不落盘
        let rejected = stage_selected_inputs(
            &[local_file.to_string_lossy().into_owned()],
            &[true],
            false,
            4,
            &temp_dir.to_string_lossy(),
            &log,
        )
        .expect_err("超限单文件应提前报错");
        assert!(rejected.contains("超过 4 GiB"));

        let _ = std::fs::remove_dir_all(&scratch);
    }
}
