//! 光盘镜像制作：文件 / 目录 → hadris 的树 → 光盘镜像（落成一个临时文件）。
//!
//! 这一步走纯 Rust 的 hadris（ISO9660 + Joliet + Rock Ridge 写入器，另有 UDF 写入器的桥接特性），进程内完成、
//! 三个平台同一份代码。Go 版在这里是「先在公共祖先目录里建硬链接暂存目录，再起 hdiutil makehybrid /
//! xorriso 子进程」——暂存目录那一步不需要了：输入直接拼成一棵树交给写入器。
//!
//! 比 Go 版多做对的（2026-12-10 逐项实测，证据见 AGENTS.md「Rust 换栈」P4 第六件）：
//! - **超 4 GiB 的文件**。ISO9660 的数据长度字段只有 32 位：Apple 的 makehybrid 把这种文件静默截成
//!   4 GiB−1 字节，没有任何警告；纯 ISO 的多区段写法 mac 内核又只认第一个区段。所以只要有一个文件超过
//!   4 GiB，镜像自动改做 ISO + UDF 桥（两套文件系统指向同一份数据）——mac 内核挂载后读回逐字节一致
//! - 单个普通文件也能刻（Go 报「不识别的镜像扩展名」）；`--volid` 在 mac 上生效（Go 把它丢了）
//! - 名字按光盘格式的规则被改写 / 截短、太深的目录被挪位，逐条写进过程日志
//! - Ctrl+C 能停：写入器每写一块之前看一眼取消标记，半成品镜像随之删除

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use hadris_fs::host::TreeOptions;
#[cfg(unix)]
use hadris_fs::{Owner, Permissions};
use hadris_fs::{DateTime, Field, Node, SetAttr, Tree, TreeEntry, Warning, WarningKind};
use hadris_io::StdIo;
use hadris_storage::BlockSize;
use hadris_storage::sync::StreamDevice;

use super::Log;
use crate::archive::cancel;
use crate::archive::common::{format_bytes, format_duration_secs, render_progress_bar};

/// 一个文件占一个区段的上限（ISO9660 的数据长度字段是 32 位）；超过它的文件要么拆成多个区段
/// （mac 内核只认第一个），要么进 UDF——所以有文件超过它，镜像就改做 ISO + UDF 桥
const SINGLE_EXTENT_LIMIT: u64 = u32::MAX as u64;

/// 光盘的一个扇区（镜像的块大小）
const DISC_BLOCK_SIZE: u32 = 2048;

/// 进度日志的间隔（过程信息，可被调用方整体忽略）
const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// 进度条宽度（格数）
const PROGRESS_BAR_WIDTH: usize = 30;

/// 临时镜像的文件名前缀
const TEMP_IMAGE_PREFIX: &str = "zpack-burn-";

/// 临时镜像的名字被同进程的别的镜像占着时，最多往后试几个序号
const TEMP_IMAGE_ATTEMPTS: u32 = 100;

/// 卷标的最长字符数：ISO9660 给 32 个，UDF 的卷描述符只放得下 30 个——桥接镜像两边共用一个卷标
const VOLUME_ID_MAX_CHARS: usize = 30;

/// 卷标清洗后一个字符都不剩时的卷标
const FALLBACK_VOLUME_ID: &str = "ZPACK";

/// ISO + UDF 桥里的 UDF 修订：1.50（NSR02）——Apple 自己的桥接镜像用的也是这一支，
/// 读得了 UDF 的系统都认；超 4 GiB 的文件从 UDF 1.02 起就支持，用不着更新的修订
const BRIDGE_UDF_REVISION: hadris_udf::UdfRevision = hadris_udf::UdfRevision::V1_50;

/// 镜像里放的是哪种格式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscFormat {
    /// ISO9660 + Joliet + Rock Ridge
    Iso,
    /// ISO9660 与 UDF 指向同一份文件数据（有超过 4 GiB 的文件时用）
    IsoUdfBridge,
}

/// 做好的镜像：一个临时文件，离开作用域即删除
#[derive(Debug)]
pub struct DiscImage {
    path: PathBuf,
    size_bytes: u64,
    format: DiscFormat,
}

impl DiscImage {
    /// 镜像文件
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 镜像的字节数（刻进光盘的就是这么多）
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    /// 镜像格式
    pub fn format(&self) -> DiscFormat {
        self.format
    }
}

impl Drop for DiscImage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 把输入（目录、文件都行，任意多个）做成光盘镜像，落在 `temp_dir`（空串 = 系统临时目录）下。
/// 单个目录输入直接当盘的根；多个输入各按自己的名字并排放在盘的根下，重名的加 `-2`、`-3` 后缀
pub fn master_image(
    inputs: &[String],
    volume_id: &str,
    temp_dir: &str,
    log: &Log,
) -> Result<DiscImage, String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    let tree = build_tree(inputs)?;
    let format = if needs_udf_bridge(&tree) {
        DiscFormat::IsoUdfBridge
    } else {
        DiscFormat::Iso
    };
    let now =
        DateTime::new(unix_seconds_now(), 0).map_err(|err| format!("取当前时间失败：{err}"))?;
    let planned = if format == DiscFormat::IsoUdfBridge {
        hadris_udf::plan_bridge(
            &tree,
            &iso_options(volume_id, now),
            &udf_options(volume_id, now),
        )
    } else {
        hadris_iso::plan(&tree, &iso_options(volume_id, now))
    }
    .map_err(|err| format!("生成光盘镜像失败: {err}"))?;

    let (path, file) = create_image_file(temp_dir, planned.size())?;
    let written = Arc::new(AtomicI64::new(0));
    let progress = start_progress(Arc::clone(&written), planned.size(), log);
    let sink = ImageSink {
        file,
        written: Arc::clone(&written),
    };
    let block_size = BlockSize::new(DISC_BLOCK_SIZE).expect("2048 是 2 的幂");
    // StdIo 把 std::io 的读写挪给 hadris 的同步接口；错误原样是 io::Error
    let device = StreamDevice::new(StdIo::new(sink), block_size)
        .map_err(|err| format!("生成光盘镜像失败: {err}"))?;
    let result = if format == DiscFormat::IsoUdfBridge {
        hadris_udf::sync::write_bridge(
            device,
            &tree,
            &iso_options(volume_id, now),
            &udf_options(volume_id, now),
        )
    } else {
        hadris_iso::sync::write(device, &tree, &iso_options(volume_id, now))
    };
    drop(progress);
    let report = match result {
        Ok(report) => report,
        Err(err) => {
            let _ = std::fs::remove_file(&path);
            return Err(if cancel::is_cancel_requested() {
                cancel::CANCEL_MESSAGE.to_string()
            } else {
                format!("生成光盘镜像失败: {err}")
            });
        }
    };
    report_warnings(report.warnings(), log);
    Ok(DiscImage {
        path,
        size_bytes: report.size(),
        format,
    })
}

/// 卷标的清洗：ISO9660 只收大写的 A-Z、0-9 和下划线，首尾的下划线去掉，一个不剩时用 `ZPACK`
pub fn sanitize_volume_id(raw: &str) -> String {
    let mut label: String = raw
        .chars()
        .map(|character| character.to_ascii_uppercase())
        .filter(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || *character == '_'
        })
        .collect();
    while label.starts_with('_') {
        label.remove(0);
    }
    while label.ends_with('_') {
        label.pop();
    }
    if label.is_empty() {
        return FALLBACK_VOLUME_ID.to_string();
    }
    label.truncate(VOLUME_ID_MAX_CHARS);
    label
}

/// ISO9660 这一套的选项：三级 interchange（超 4 GiB 的文件拆成多个区段）、Joliet 给 Windows 长文件名、
/// Rock Ridge 存权限 / 时间 / 符号链接 / 硬链接，与 mkisofs 的 `-J -r` 同款
fn iso_options(volume_id: &str, now: DateTime) -> hadris_iso::IsoOptions {
    hadris_iso::IsoOptions::new()
        .with_id(hadris_iso::IsoId::Volume, volume_id)
        .with_level(hadris_iso::IsoLevel::L3)
        .with_joliet()
        .with_rock_ridge()
        .with_time(now)
}

/// UDF 这一套的选项（只有桥接镜像用得到）
fn udf_options(volume_id: &str, now: DateTime) -> hadris_udf::UdfOptions {
    hadris_udf::UdfOptions::new()
        .with_id(hadris_udf::UdfId::Volume, volume_id)
        .with_id(hadris_udf::UdfId::LogicalVolume, volume_id)
        .with_revision(BRIDGE_UDF_REVISION)
        .with_time(now)
}

fn unix_seconds_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0)
}

// ── 输入 → 树 ──

/// 输入拼成一棵树。单个目录输入就是盘的根（同 hdiutil makehybrid 的语义）；多个输入并排放在根下。
/// 目录里的东西原样读进来：硬链接还是硬链接、符号链接存目标、权限与时间留着给 Rock Ridge
fn build_tree(inputs: &[String]) -> Result<Tree, String> {
    let options = TreeOptions::new();
    if inputs.len() == 1 && path_is_dir(&inputs[0]) {
        return read_tree(&inputs[0], &options);
    }
    let mut tree = Tree::new();
    let mut used_names: Vec<Vec<u8>> = Vec::new();
    // 硬链接：同一个节点在树里已经有名字了，后面的名字只补一条链接
    let mut hard_link_paths: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    for input in inputs {
        let name = unique_name(&crate::contract::gopath::base(input), &mut used_names);
        let path = tree_path(Vec::new(), &name);
        if path_is_dir(input) {
            let subtree = read_tree(input, &options)?;
            graft(&mut tree, &path, &subtree.root(), &mut hard_link_paths)?;
        } else {
            let node = standalone_file(input)?;
            tree.insert(&path, node)
                .map_err(|err| format!("生成光盘镜像失败: {err}"))?;
        }
    }
    Ok(tree)
}

fn read_tree(root: &str, options: &TreeOptions) -> Result<Tree, String> {
    hadris_fs::host::read_tree(root, options)
        .map(|(tree, _skipped)| tree)
        .map_err(|err| format!("生成光盘镜像失败: {err}"))
}

fn path_is_dir(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// 顶层名字不重复：第二次出现的 `a.txt` 记成 `a-2.txt`，再往后 `-3`、`-4`
fn unique_name(raw: &str, used_names: &mut Vec<Vec<u8>>) -> Vec<u8> {
    let extension = crate::contract::gopath::ext(raw);
    let stem = raw.strip_suffix(extension).unwrap_or(raw);
    let mut candidate = raw.to_string();
    let mut suffix = 2;
    while used_names.iter().any(|used| used == candidate.as_bytes()) {
        candidate = format!("{stem}-{suffix}{extension}");
        suffix += 1;
    }
    used_names.push(candidate.as_bytes().to_vec());
    candidate.into_bytes()
}

fn tree_path(mut parent: Vec<u8>, name: &[u8]) -> Vec<u8> {
    if !parent.is_empty() {
        parent.push(b'/');
    }
    parent.extend_from_slice(name);
    parent
}

/// 把读进来的一棵子树接到目标树的 `path` 上（节点连属性一起克隆，硬链接的关系保持）
fn graft(
    target: &mut Tree,
    path: &[u8],
    entry: &TreeEntry<'_>,
    hard_link_paths: &mut BTreeMap<usize, Vec<u8>>,
) -> Result<(), String> {
    if entry.links() > 1 {
        if let Some(first) = hard_link_paths.get(&entry.id()) {
            return target
                .link(first, path)
                .map_err(|err| format!("生成光盘镜像失败: {err}"));
        }
        hard_link_paths.insert(entry.id(), path.to_vec());
    }
    target
        .insert(path, entry.node().clone())
        .map_err(|err| format!("生成光盘镜像失败: {err}"))?;
    if entry.node().file_type() == hadris_fs::FileType::Dir {
        for (child_name, child) in entry.children() {
            graft(
                target,
                &tree_path(path.to_vec(), child_name.as_bytes()),
                &child,
                hard_link_paths,
            )?;
        }
    }
    Ok(())
}

/// 单独列在盘的根下的一个文件：内容从原路径读，带上它自己的权限与时间
fn standalone_file(path: &str) -> Result<Node, String> {
    let content = hadris_fs::host::file(path).map_err(|err| format!("生成光盘镜像失败: {err}"))?;
    let metadata = std::fs::metadata(path).map_err(|err| {
        format!(
            "生成光盘镜像失败: {}",
            crate::contract::gopath::go_path_error("stat", path, &err)
        )
    })?;
    Ok(Node::file(content).with_attrs(host_attrs(&metadata)))
}

/// 主机上这个文件的时间与权限（同 hadris 读目录时给每个节点的）
fn host_attrs(metadata: &std::fs::Metadata) -> SetAttr {
    let mut attrs = SetAttr::new();
    if let Some(time) = metadata.modified().ok().and_then(unix_date_time) {
        attrs = attrs.with_modified(time);
    }
    if let Some(time) = metadata.accessed().ok().and_then(unix_date_time) {
        attrs = attrs.with_accessed(time);
    }
    if let Some(time) = metadata.created().ok().and_then(unix_date_time) {
        attrs = attrs.with_created(time);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        attrs = attrs
            .with_permissions(Permissions::new(metadata.mode()))
            .with_owner(Owner::new(metadata.uid(), metadata.gid()));
    }
    attrs
}

/// 1970 年之后的时间才有（ISO9660 的日期字段从 1980 年起，更早的由写入器按格式截去）
fn unix_date_time(time: std::time::SystemTime) -> Option<DateTime> {
    let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
    DateTime::new(i64::try_from(since.as_secs()).ok()?, 0).ok()
}

/// 有没有超过 4 GiB 的文件：有就得做 ISO + UDF 桥
fn needs_udf_bridge(tree: &Tree) -> bool {
    let mut pending = vec![tree.root()];
    while let Some(entry) = pending.pop() {
        if entry
            .node()
            .content()
            .is_some_and(|content| content.len() > SINGLE_EXTENT_LIMIT)
        {
            return true;
        }
        pending.extend(entry.children().map(|(_, child)| child));
    }
    false
}

// ── 落盘 ──

/// 指定的临时目录的权限位（受 umask 约束）
const TEMP_DIR_MODE: u32 = 0o755;

/// 新建一个长度正好是镜像大小的文件（稀疏：没写到的块就是零）；同一个进程连做几个镜像时序号往后排。
/// `temp_dir` 空串 = 系统临时目录；指定了落点就保证它存在（镜像与数据一样大——系统盘空间紧时指到别的盘）
fn create_image_file(temp_dir: &str, size: u64) -> Result<(PathBuf, std::fs::File), String> {
    let directory = if temp_dir.is_empty() {
        std::env::temp_dir()
    } else {
        crate::contract::gopath::mkdir_all(temp_dir, TEMP_DIR_MODE)
            .map_err(|mkdir_err| format!("无法创建临时目录: {mkdir_err}"))?;
        PathBuf::from(temp_dir)
    };
    let mut taken = None;
    for attempt in 0..TEMP_IMAGE_ATTEMPTS {
        let candidate = directory.join(format!(
            "{TEMP_IMAGE_PREFIX}{}-{attempt}.iso",
            std::process::id()
        ));
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&candidate);
        match opened {
            Ok(file) => {
                if let Err(err) = file.set_len(size) {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(format!(
                        "生成光盘镜像失败: {}",
                        crate::contract::gopath::go_path_error(
                            "write",
                            &candidate.to_string_lossy(),
                            &err
                        )
                    ));
                }
                return Ok((candidate, file));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => taken = Some(err),
            Err(err) => {
                return Err(format!(
                    "生成光盘镜像失败: {}",
                    crate::contract::gopath::go_path_error(
                        "open",
                        &candidate.to_string_lossy(),
                        &err
                    )
                ));
            }
        }
    }
    Err(match taken {
        Some(err) => format!("生成光盘镜像失败: {err}"),
        None => "生成光盘镜像失败: 临时镜像的名字都被人占了".to_string(),
    })
}

/// 镜像的输出端：写入器每写一块之前看一眼取消标记，并记下写了多少（给进度条用）
struct ImageSink {
    file: std::fs::File,
    written: Arc<AtomicI64>,
}

impl Read for ImageSink {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if cancel::is_cancel_requested() {
            return Err(cancel::checkpoint_error());
        }
        self.file.read(buf)
    }
}

impl Seek for ImageSink {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(position)
    }
}

impl Write for ImageSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if cancel::is_cancel_requested() {
            return Err(cancel::checkpoint_error());
        }
        let count = self.file.write(buf)?;
        self.written.fetch_add(count as i64, Ordering::SeqCst);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

// ── 过程日志 ──

/// 进度线程的停止器：显式 `stop()`，或离开作用域时自动停
struct ProgressStopper {
    stop_sender: Option<mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProgressStopper {
    fn stop(&mut self) {
        self.stop_sender.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProgressStopper {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 每 5 秒报一行「生成镜像中」的进度；不到 5 秒就写完的不报
fn start_progress(written: Arc<AtomicI64>, total_bytes: u64, log: &Log) -> ProgressStopper {
    let (stop_sender, stop_receiver) = mpsc::channel::<()>();
    let log = Arc::clone(log);
    let start_time = Instant::now();
    let handle = std::thread::spawn(move || {
        let mut next_tick = Instant::now() + PROGRESS_INTERVAL;
        loop {
            match stop_receiver.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if total_bytes > 0 {
                        let done = written.load(Ordering::SeqCst).max(0) as u64;
                        let percent = (done as f64 / total_bytes as f64 * 100.0).min(100.0);
                        let elapsed = start_time.elapsed().as_secs_f64();
                        let speed = if elapsed > 0.0 {
                            done as f64 / elapsed
                        } else {
                            0.0
                        };
                        let remaining = if speed > 0.0 {
                            format_duration_secs((total_bytes.saturating_sub(done)) as f64 / speed)
                        } else {
                            "--".to_string()
                        };
                        crate::contract::emit_log(
                            log.as_ref(),
                            format!(
                                "生成镜像中 {} {percent:.1}% | {}/{} | {}/s | 剩余 {remaining}",
                                render_progress_bar(percent / 100.0, PROGRESS_BAR_WIDTH),
                                format_bytes(done as i64),
                                format_bytes(total_bytes as i64),
                                format_bytes(speed as i64),
                            ),
                        );
                    }
                    next_tick += PROGRESS_INTERVAL;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) | Ok(()) => return,
            }
        }
    });
    ProgressStopper {
        stop_sender: Some(stop_sender),
        handle: Some(handle),
    }
}

/// 写入器做了哪些调整（名字改写 / 截短、太深的目录挪位、存不下的属性、跳过的条目），逐条写进过程日志。
/// 文案照实际发生的事写：Joliet 那一层的改写只影响 Windows（它不认 Rock Ridge），mac / Linux 读
/// Rock Ridge 看到的是原名——2026-12-10 拿 hadris 造的镜像挂到 mac 内核上对照过
fn report_warnings(warnings: &[Warning], log: &Log) {
    for warning in warnings {
        let path = show_path(warning.path());
        let stored = show_name(warning.stored_as());
        let text = match warning.kind() {
            WarningKind::Renamed if warning.stored_as().is_some() => {
                if warning.message().contains(JOLIET_LAYER_MARK) {
                    let cut = char_count(warning.stored_as()) < char_count(warning.path());
                    let (what, result) = if cut {
                        ("名字超过 64 个字符，Joliet 这一层把它截短了", "截短后的")
                    } else {
                        (
                            "名字里有 Joliet 存不下的字符（表情符号、它禁用的符号），在这一层换成了下划线",
                            "改写后的",
                        )
                    };
                    format!(
                        "{what}: {path} -> {stored}（Windows 读的是这一层，看到的是{result}；mac / Linux 读 Rock Ridge，是原名）"
                    )
                } else {
                    format!(
                        "光盘格式存不下这个名字，已改写: {path} -> {stored}（刻出来的盘上看到的是改写后的名字）"
                    )
                }
            }
            WarningKind::Renamed if warning.message().contains(CASE_COLLISION_MARK) => format!(
                "名字只在大小写上与同目录的另一个条目不同（Windows / macOS 不分大小写，刻出来的盘上只能看到其中一个）: {path}"
            ),
            WarningKind::Renamed => {
                format!("名字按光盘格式的规则调整: {path}（{}）", warning.message())
            }
            WarningKind::Truncated => {
                format!("名字超过光盘格式的长度上限，已截短: {path} -> {stored}")
            }
            WarningKind::Deduplicated => {
                format!("调整后与别的条目重名，已加后缀: {path} -> {stored}")
            }
            WarningKind::Relocated => format!(
                "目录超过 8 层（ISO9660 的上限），深处的目录挪到了盘上的 rr_moved 目录里，原位置留了个指过去的条目: {path}（认 Rock Ridge 的系统照原路径访问；盘的根下会多出一个 rr_moved 目录）"
            ),
            WarningKind::Dropped(field) => {
                if warning.path().is_some() {
                    format!("光盘格式存不下{}，已略去: {path}", field_name(&field))
                } else {
                    format!(
                        "光盘格式存不下{}，{} 个条目都已略去",
                        field_name(&field),
                        warning.count()
                    )
                }
            }
            WarningKind::Skipped => {
                format!(
                    "没能写进镜像，已跳过: {path}（光盘格式放不下这类条目，比如 FIFO / 套接字）"
                )
            }
            WarningKind::Boot => continue,
            _ => format!("镜像里有一处调整: {warning}"),
        };
        crate::contract::emit_log(log.as_ref(), text);
    }
}

/// hadris 的说明里带这个词的改写发生在 Joliet 那一层（版本钉死，这几句英文原文不变）
const JOLIET_LAYER_MARK: &str = "Joliet";

/// 只在大小写上撞名的那一条
const CASE_COLLISION_MARK: &str = "only in case";

fn char_count(name: Option<&[u8]>) -> usize {
    show_name(name).chars().count()
}

/// 存不下的属性的名字
fn field_name(field: &Field) -> &'static str {
    match field {
        Field::Created => "创建时间",
        Field::Modified => "修改时间",
        Field::Accessed => "访问时间",
        Field::Changed => "属性变更时间",
        Field::Permissions => "权限位",
        Field::Owner => "属主",
        Field::Attributes => "属性",
        Field::Device => "设备号",
        // 库把这个枚举标了「还可能加变体」
        _ => "某个属性",
    }
}

fn show_path(path: Option<&[u8]>) -> String {
    path.map(crate::contract::gostr::decode_lossy)
        .unwrap_or_else(|| "<根>".to_string())
}

fn show_name(name: Option<&[u8]>) -> String {
    name.map(crate::contract::gostr::decode_lossy)
        .unwrap_or_else(|| "<无>".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// 卷标：只留大写的 A-Z、0-9 和下划线，去掉首尾下划线，最长 30 个字符，空了用 ZPACK
    #[test]
    fn volume_id_follows_iso9660_rules() {
        assert_eq!(sanitize_volume_id("my disc"), "MYDISC");
        assert_eq!(sanitize_volume_id("照片2026"), "2026");
        assert_eq!(sanitize_volume_id("__hello__"), "HELLO");
        assert_eq!(sanitize_volume_id("___"), "ZPACK");
        assert_eq!(sanitize_volume_id(""), "ZPACK");
        assert_eq!(
            sanitize_volume_id("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"),
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123"
        );
    }

    /// 顶层重名：第二次出现的加 -2，再往后 -3；扩展名留在后面
    #[test]
    fn duplicate_names_get_suffixes() {
        let mut used: Vec<Vec<u8>> = Vec::new();
        assert_eq!(unique_name("a.txt", &mut used), b"a.txt".to_vec());
        assert_eq!(unique_name("a.txt", &mut used), b"a-2.txt".to_vec());
        assert_eq!(unique_name("a.txt", &mut used), b"a-3.txt".to_vec());
        assert_eq!(unique_name("bare", &mut used), b"bare".to_vec());
        assert_eq!(unique_name("a-2.txt", &mut used), b"a-2-2.txt".to_vec());
    }

    /// 写入器的调整逐条说清楚：Joliet 的截短 / 改写只影响 Windows，大小写撞名要点名，挪位要说盘上多了什么
    #[test]
    fn warnings_say_what_happened() {
        let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        let log: Log = Arc::new(move |line| {
            sink.lock().expect("日志锁").push(line.message.clone());
        });
        let long_path = format!("LLL{}", "L".repeat(60));
        report_warnings(
            &[
                Warning::new(WarningKind::Relocated, "rock ridge relocation")
                    .with_path("a/b/c/d/e/f/g/h"),
                Warning::new(
                    WarningKind::Renamed,
                    "the Joliet name is cut to 64 characters",
                )
                .with_path(long_path.as_bytes())
                .with_stored_as("LLL"),
                Warning::new(
                    WarningKind::Renamed,
                    "characters outside the Basic Multilingual Plane become _ in the Joliet name",
                )
                .with_path("party.txt".as_bytes())
                .with_stored_as("_ party.txt"),
                Warning::new(WarningKind::Deduplicated, "udf name").with_path(b"x").with_stored_as(b"X"),
                Warning::new(WarningKind::Skipped, "iso 9660 stores no fifos or sockets")
                    .with_path(b"pipe"),
                Warning::new(
                    WarningKind::Renamed,
                    "the Joliet name differs from a sibling's only in case; case-insensitive readers see one of them",
                )
                .with_path(b"a.TXT"),
                Warning::new(WarningKind::Dropped(Field::Owner), "needs rock ridge").with_count(3),
                Warning::new(WarningKind::Boot, "el torito"),
            ],
            &log,
        );
        let lines = lines.lock().expect("日志锁").clone();
        assert_eq!(
            lines,
            [
                "目录超过 8 层（ISO9660 的上限），深处的目录挪到了盘上的 rr_moved 目录里，原位置留了个指过去的条目: a/b/c/d/e/f/g/h（认 Rock Ridge 的系统照原路径访问；盘的根下会多出一个 rr_moved 目录）".to_string(),
                format!("名字超过 64 个字符，Joliet 这一层把它截短了: {long_path} -> LLL（Windows 读的是这一层，看到的是截短后的；mac / Linux 读 Rock Ridge，是原名）"),
                "名字里有 Joliet 存不下的字符（表情符号、它禁用的符号），在这一层换成了下划线: party.txt -> _ party.txt（Windows 读的是这一层，看到的是改写后的；mac / Linux 读 Rock Ridge，是原名）".to_string(),
                "调整后与别的条目重名，已加后缀: x -> X".to_string(),
                "没能写进镜像，已跳过: pipe（光盘格式放不下这类条目，比如 FIFO / 套接字）".to_string(),
                "名字只在大小写上与同目录的另一个条目不同（Windows / macOS 不分大小写，刻出来的盘上只能看到其中一个）: a.TXT".to_string(),
                "光盘格式存不下属主，3 个条目都已略去".to_string(),
            ]
        );
    }

    /// 树的拼法：单个目录就是根；多个输入并排，目录按自己的名字挂进去，符号链接与硬链接保持原样
    #[test]
    fn trees_follow_the_input_shape() {
        let scratch = std::env::temp_dir().join(format!("zpack-burn-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(scratch.join("dir/sub/deep")).expect("建目录");
        std::fs::write(scratch.join("dir/one.txt"), "one").expect("写文件");
        std::fs::write(scratch.join("dir/sub/two.txt"), "two").expect("写文件");
        let single =
            read_tree(&scratch.join("dir").to_string_lossy(), &TreeOptions::new()).expect("读目录");
        let names: Vec<String> = single
            .root()
            .children()
            .map(|(name, _)| String::from_utf8_lossy(name.as_bytes()).into_owned())
            .collect();
        assert_eq!(names, ["one.txt", "sub"]);

        std::fs::write(scratch.join("loose.txt"), "loose").expect("写文件");
        std::fs::write(scratch.join("dir/one.txt"), "one again").expect("写文件");
        std::fs::hard_link(scratch.join("loose.txt"), scratch.join("twin.txt")).expect("硬链接");
        #[cfg(unix)]
        std::os::unix::fs::symlink("one.txt", scratch.join("dir/link.txt")).expect("符号链接");
        let merged = build_tree(&owned(&[
            &scratch.join("dir").to_string_lossy(),
            &scratch.join("loose.txt").to_string_lossy(),
            &scratch.join("twin.txt").to_string_lossy(),
        ]))
        .expect("拼树");
        assert!(
            merged.get("/one.txt").is_none(),
            "单个目录的根下不该再多出一层"
        );
        let root: Vec<String> = merged
            .root()
            .children()
            .map(|(name, _)| String::from_utf8_lossy(name.as_bytes()).into_owned())
            .collect();
        assert_eq!(root, ["dir", "loose.txt", "twin.txt"]);
        assert!(
            merged
                .get("/dir/one.txt")
                .is_some_and(|node| node.file_type() == hadris_fs::FileType::File)
        );
        assert!(
            merged
                .get("/dir/sub/deep")
                .is_some_and(|node| node.file_type() == hadris_fs::FileType::Dir)
        );
        #[cfg(unix)]
        assert_eq!(
            merged.get("/dir/link.txt").and_then(|node| node.target()),
            Some(&b"one.txt"[..])
        );

        let _ = std::fs::remove_dir_all(&scratch);
    }
}
