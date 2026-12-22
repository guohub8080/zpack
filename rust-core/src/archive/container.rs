//! 随机访问容器（7z / rar / cab / wim / ar / asar / iso）共用的解出骨架与安全预扫。
//!
//! Go 侧是 `core/container.go`（serialContainerExtract）与 `core/container_parallel.go`
//! （parallelContainerExtract）两份同构代码，这里合成一份：各格式完成自己的预扫
//! （名字解码 / 路径安全 / 重名拒绝 / 加密明示）产出条目清单，交给这里定根、落地、报进度。
//!
//! 条目自带「开读流」闭包：普通文件由 [`extract_container_entries`] 串行或按线程池解出；
//! 顺序流驱动（7z 的压缩块、rar 的固实流）经 [`ExtractPlan`] 先定「跳不跳」再决定解不解码。

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::cancel::{self, CancelAwareReader};
use super::common::{
    LogSink, ProgressReporter, ProgressStopper, ScannedEntry, clean_entry_name, decode_entry_name,
    duplicate_check_key, is_unsafe_entry_path, prepare_extract_root,
};
use super::source::ArchiveSource;
use super::writeout::{self, CopyFileOptions, TargetFile};
use super::{EngineError, ExtractOptions, ExtractStats, Logger};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;
use crate::contract::gotext;

/// 条目的落地类型
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerEntryKind {
    /// 目录条目：只建目录
    Dir,
    /// 普通文件：经 `opener` 开流写出
    File,
    /// 符号链接：`link_target` 原样落地（目标安不安全由各格式的预扫判）
    Symlink,
    /// 符号链接，但目标写在条目数据里（7z 的 Unix 扩展属性条目）：先按文件开目标，
    /// 读完数据再由 [`ExtractPlan::finish_symlink_payload`] 换成链接
    SymlinkPayload,
}

/// 「开一条读流」：每次调用给出从头开始的新读流（线程池的工人各开各的）
pub type EntryOpener = Arc<dyn Fn() -> Result<Box<dyn Read + Send>, String> + Send + Sync>;

/// 预扫得到的一个容器条目
#[derive(Clone)]
pub struct ContainerEntry {
    /// 归档里的原始条目名（报错用）
    pub raw_name: GoStr,
    /// 解码、归一后的名字（落盘用）
    pub clean_name: GoStr,
    pub kind: ContainerEntryKind,
    /// 符号链接的目标（其余类型为空）
    pub link_target: GoStr,
    /// 落盘权限位（0 = 缺省 0644）
    pub file_mode: u32,
    /// 解压后的尺寸（符号链接、目录为 0）
    pub size: u64,
    /// 压缩后的尺寸（列不出逐条压缩尺寸的格式为 0）
    pub compressed_size: u64,
    /// 条目数据带加密
    pub encrypted: bool,
    /// 原始修改时间（可恢复的格式由预扫填上）
    pub modified: Option<SystemTime>,
    /// 普通文件的开读流闭包（目录 / 符号链接没有）
    pub opener: Option<EntryOpener>,
}

impl ContainerEntry {
    /// 普通文件条目
    pub fn file(raw_name: GoStr, clean_name: GoStr, file_mode: u32, opener: EntryOpener) -> Self {
        ContainerEntry {
            raw_name,
            clean_name,
            kind: ContainerEntryKind::File,
            link_target: GoStr::default(),
            file_mode,
            size: 0,
            compressed_size: 0,
            encrypted: false,
            modified: None,
            opener: Some(opener),
        }
    }

    /// 目录条目
    pub fn dir(raw_name: GoStr, clean_name: GoStr) -> Self {
        ContainerEntry {
            raw_name,
            clean_name,
            kind: ContainerEntryKind::Dir,
            link_target: GoStr::default(),
            file_mode: 0,
            size: 0,
            compressed_size: 0,
            encrypted: false,
            modified: None,
            opener: None,
        }
    }

    /// 符号链接条目
    pub fn symlink(raw_name: GoStr, clean_name: GoStr, link_target: GoStr) -> Self {
        ContainerEntry {
            raw_name,
            clean_name,
            kind: ContainerEntryKind::Symlink,
            link_target,
            file_mode: 0,
            size: 0,
            compressed_size: 0,
            encrypted: false,
            modified: None,
            opener: None,
        }
    }

    /// 符号链接载荷条目（目标 = 条目数据；`opener` 开出的读流给的是目标路径）
    pub fn symlink_payload(
        raw_name: GoStr,
        clean_name: GoStr,
        file_mode: u32,
        opener: EntryOpener,
    ) -> Self {
        let mut entry = Self::file(raw_name, clean_name, file_mode, opener);
        entry.kind = ContainerEntryKind::SymlinkPayload;
        entry
    }

    /// 是否目录条目
    pub fn is_dir(&self) -> bool {
        self.kind == ContainerEntryKind::Dir
    }
}

/// 条目名的三连：GBK 尽力解码 → 路径安全检查 → 归一（反斜杠 + Clean）。
/// 根占位条目（归一后为空）返回 `None`，调用方跳过
pub fn decode_container_entry_name(
    raw_name: &GoStr,
    log: Option<&LogSink>,
) -> Result<Option<GoStr>, EngineError> {
    let (decoded_name, converted) = decode_entry_name(raw_name, false);
    if is_unsafe_entry_path(raw_name) || is_unsafe_entry_path(&decoded_name) {
        return Err(format!("归档含不安全路径: {}", raw_name.lossy_text()).into());
    }
    if converted && let Some(log) = log {
        crate::contract::emit_log(
            log.as_ref(),
            format!(
                "条目名按 GBK 解码: {} -> {}",
                gotext::quote_bytes(raw_name),
                gotext::quote_bytes(&decoded_name)
            ),
        );
    }
    let clean_name = clean_entry_name(&decoded_name);
    Ok((!clean_name.is_empty()).then_some(clean_name))
}

/// `test` 的未校验明细里最多点名的条目数（其余以总数概括）
const UNVERIFIED_NAME_SHOWN: usize = 3;

/// 符号链接载荷的长度上限（PATH_MAX 的常见值；超过就不是链接目标）
pub const MAX_SYMLINK_TARGET_BYTES: u64 = 4096;

/// 一串条目名的概括：点名前几个，其余以总数收尾（`a, b 等 N 个`）
pub fn summarize_entry_names(names: &[GoStr]) -> String {
    let shown_names: Vec<String> = names
        .iter()
        .take(UNVERIFIED_NAME_SHOWN)
        .map(GoStr::lossy_text)
        .collect();
    let mut summary = shown_names.join(", ");
    if names.len() > shown_names.len() {
        summary = format!("{summary} 等 {} 个", names.len());
    }
    summary
}

/// `test` 的「加密条目未校验」明细：没密码可解的加密条目点名几个，其余以总数概括
pub fn unverified_encrypted_failure(unverified: &[GoStr], scheme_name: &str) -> String {
    format!(
        "加密条目未校验（{scheme_name}，需要 --password）: {}",
        summarize_entry_names(unverified)
    )
}

/// 目录条目的列表名：补尾斜杠（与 zip / tar 的列表口径一致——zip / tar 的头里目录名自带斜杠，
/// 7z / rar / cab 这些的头里不带）
pub fn directory_listing_name(name: &GoStr, is_dir: bool) -> GoStr {
    if is_dir && name.last() != Some(&b'/') {
        GoStr::from_bytes([name.as_bytes(), b"/"].concat())
    } else {
        name.clone()
    }
}

/// 重名登记处：非目录条目重名即拒——并行写出同名目标会互相践踏，无法安全解压
#[derive(Default)]
pub struct NameRegistry {
    seen_names: HashSet<GoStr>,
}

impl NameRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个条目名；重复的非目录条目报「归档含重复条目名」
    pub fn register(
        &mut self,
        clean_name: &GoStr,
        kind: ContainerEntryKind,
    ) -> Result<(), EngineError> {
        let key = duplicate_check_key(clean_name);
        if kind != ContainerEntryKind::Dir && !self.seen_names.insert(key) {
            return Err(format!("归档含重复条目名: {}", clean_name.lossy_text()).into());
        }
        Ok(())
    }
}

/// 整档单密码：显式 `--password` 优先，其次密码表的 `*` 兜底规则。
/// 头加密的 7z / rar 在列得出条目之前就要密码，逐文件匹配无从谈起
pub fn archive_password(password: &str, resolver: Option<&super::PasswordTable>) -> String {
    if !password.is_empty() {
        return password.to_string();
    }
    resolver
        .and_then(super::PasswordTable::wildcard_password)
        .unwrap_or_default()
}

/// 逐条目密码：密码表命中的规则优先，未命中回退整档密码
pub fn entry_password(entry_name: &GoStr, options: &ExtractOptions) -> String {
    options
        .password_resolver
        .as_ref()
        .and_then(|resolver| resolver.resolve(entry_name))
        .unwrap_or_else(|| options.password.clone())
}

/// 单个条目的解出结果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryOutcome {
    /// 文件已写出（含符号链接）
    Extracted,
    /// 目标已存在，跳过
    Skipped,
    /// 目录条目：不计数
    Directory,
}

/// [`ExtractPlan::open_entry_target`] 的结果
pub enum EntryTarget {
    /// 目录已建
    Directory,
    /// 符号链接已建
    LinkCreated,
    /// 目标已存在，跳过（跳过计数已加）
    Skipped,
    /// 目标文件已建出来，等写入
    File(std::fs::File),
}

/// 一轮解出的错误记录：对外只报一个失败，报「归档顺序最靠前」的那一个。并行的工人谁先
/// 失败取决于线程调度，文案不能跟着变（同一个归档、同一个错密码，连跑几次点名不同的条目）
/// ——带条目下标的失败按下标取最小的；没有下标的（开流失败、顺序流的回调）排在它们之后，
/// 彼此之间先到先得
#[derive(Default)]
pub struct FailureRecord {
    recorded: Mutex<Option<(usize, EngineError)>>,
}

/// 没有归档顺序可记的失败用的下标：排在所有带下标的失败之后
const NO_ENTRY_ORDER: usize = usize::MAX;

impl FailureRecord {
    /// 记一个失败：下标比已记的小才替换（取消按同一规则参与排序）
    pub fn record(&self, order: usize, failure: EngineError) {
        let mut recorded = self
            .recorded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if recorded
            .as_ref()
            .is_some_and(|(recorded_order, _)| *recorded_order <= order)
        {
            return;
        }
        *recorded = Some((order, failure));
    }

    /// 记一个没有归档顺序的失败（开流失败、顺序流的回调、取消）
    pub fn record_unordered(&self, failure: EngineError) {
        self.record(NO_ENTRY_ORDER, failure);
    }

    /// 取出最终要报的那个失败
    pub fn take(&self) -> Option<EngineError> {
        self.recorded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .map(|(_, failure)| failure)
    }
}

/// 一轮解出的共享计划：根目录、进度、跳过计数与错误记录（串行与线程池共用）
pub struct ExtractPlan {
    /// 解压根目录（绝对路径）
    pub absolute_root: String,
    /// 同上，条目名拼路径用
    root_name: GoStr,
    force_overwrite: bool,
    skipped_files: AtomicI64,
    pub progress: Arc<ProgressReporter>,
    next_task: AtomicUsize,
    stop: AtomicBool,
    failures: FailureRecord,
    log: Option<LogSink>,
}

impl ExtractPlan {
    /// 智能解压定根 + 进度总量（非目录条目计文件数与字节数）
    pub fn new(
        source: &ArchiveSource,
        options: &ExtractOptions,
        entries: &[ContainerEntry],
        log: Logger,
    ) -> Result<Self, EngineError> {
        let root_entries: Vec<ScannedEntry> = entries
            .iter()
            .map(|entry| ScannedEntry {
                clean_name: entry.clean_name.clone(),
                is_dir_entry: entry.is_dir(),
            })
            .collect();
        let absolute_root =
            prepare_extract_root(&options.output_dir, &source.display_path, &root_entries)?;
        let total_files = entries.iter().filter(|entry| !entry.is_dir()).count() as i64;
        let total_bytes: i64 = entries
            .iter()
            .filter(|entry| !entry.is_dir())
            .map(|entry| entry.size as i64)
            .sum();
        Ok(ExtractPlan {
            root_name: GoStr::from_utf8(absolute_root.clone()),
            absolute_root,
            force_overwrite: options.force,
            skipped_files: AtomicI64::new(0),
            progress: ProgressReporter::new(total_files, total_bytes, log.clone()),
            next_task: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            failures: FailureRecord::default(),
            log,
        })
    }

    /// 条目的落盘路径
    pub fn target_path(&self, entry: &ContainerEntry) -> OsString {
        self.root_name.join(&entry.clean_name).to_os_string()
    }

    /// 解出结果 → 进度 / 跳过计数
    pub fn note_outcome(&self, entry: &ContainerEntry, outcome: EntryOutcome) {
        match outcome {
            EntryOutcome::Extracted => {
                self.progress.add_done_file();
                self.progress.add_done_bytes(entry.size as i64);
            }
            EntryOutcome::Skipped => {
                self.skipped_files.fetch_add(1, Ordering::SeqCst);
            }
            EntryOutcome::Directory => {}
        }
    }

    /// 条目落地出错的对外文案：「写出 <条目> 失败: <原因>」（取消原样）
    pub fn wrap_entry_failure(
        &self,
        entry: &ContainerEntry,
        entry_err: EngineError,
    ) -> EngineError {
        match entry_err {
            cancelled @ EngineError::Cancelled => cancelled,
            EngineError::Message(error_text) => EngineError::Message(format!(
                "写出 {} 失败: {error_text}",
                entry.raw_name.lossy_text()
            )),
        }
    }

    /// 条目落地出错：记下（「写出 <条目> 失败: <原因>」）并叫停其他工人。
    /// 顺序流的回调从这里报错（回调按归档顺序来，先后天然确定）
    pub fn fail_entry(&self, entry: &ContainerEntry, entry_err: EngineError) {
        self.fail(self.wrap_entry_failure(entry, entry_err));
    }

    /// 线程池里的条目落地出错：带上它在清单里的下标——并行时谁先失败不确定，
    /// 对外报的是下标最小的那个（见 [`FailureRecord`]）
    pub fn fail_entry_at(
        &self,
        entry_order: usize,
        entry: &ContainerEntry,
        entry_err: EngineError,
    ) {
        self.stop.store(true, Ordering::SeqCst);
        self.failures
            .record(entry_order, self.wrap_entry_failure(entry, entry_err));
    }

    /// 记下一个没有归档顺序的失败并叫停其他工人
    pub fn fail(&self, plan_err: EngineError) {
        self.stop.store(true, Ordering::SeqCst);
        self.failures.record_unordered(plan_err);
    }

    /// 用户已请求取消
    pub fn cancel_requested(&self) -> bool {
        cancel::is_cancel_requested()
    }

    /// 已叫停（出了错或用户取消）：工人看了它就不再领新任务
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || cancel::is_cancel_requested()
    }

    /// 单条落地的本体：目录 / 符号链接直接落地；普通文件给出 `reader` 时写入，
    /// 没给出就经 opener 开流。建出来的目标文件没写成功就删掉（取消除外）
    fn extract_entry_inner(
        &self,
        entry: &ContainerEntry,
        reader: Option<&mut dyn Read>,
    ) -> Result<EntryOutcome, EngineError> {
        if cancel::is_cancel_requested() {
            return Err(EngineError::Cancelled);
        }
        let target_file = match self.open_entry_target(entry)? {
            EntryTarget::Directory => return Ok(EntryOutcome::Directory),
            EntryTarget::LinkCreated => return Ok(EntryOutcome::Extracted),
            EntryTarget::Skipped => return Ok(EntryOutcome::Skipped),
            EntryTarget::File(target_file) => target_file,
        };
        let write_result = match reader {
            Some(stream_reader) => self.write_entry_payload(entry, stream_reader, target_file),
            None => {
                // opener 在目标文件建出来之后才开：开流失败不能提前返回，
                // 要走到下面的 discard 把空文件删掉（留着的话，不带 --force 重试会被当成已存在跳过）
                let opener = entry.opener.as_ref().expect("普通文件条目必有 opener");
                match opener() {
                    Err(open_err) => Err(EngineError::Message(open_err)),
                    Ok(mut opened) => self.write_entry_payload(entry, opened.as_mut(), target_file),
                }
            }
        };
        writeout::discard_created_file_on_failure(write_result, &self.target_path(entry))
    }

    /// 单条落地（目录 / 符号链接 / 经 opener 开流的普通文件）；失败由调用方统一成「写出 <名> 失败」
    pub fn extract_entry(&self, entry: &ContainerEntry) -> Result<EntryOutcome, EngineError> {
        self.extract_entry_inner(entry, None)
    }

    /// 目标文件写完：普通文件整流写出；符号链接载荷读完目标（上限见 [`MAX_SYMLINK_TARGET_BYTES`]）
    /// 再把占位文件换成链接
    fn write_entry_payload(
        &self,
        entry: &ContainerEntry,
        reader: &mut dyn Read,
        target_file: std::fs::File,
    ) -> Result<EntryOutcome, EngineError> {
        let mut cancel_aware = CancelAwareReader::new(reader);
        if entry.kind != ContainerEntryKind::SymlinkPayload {
            return self.write_entry_stream(entry, &mut cancel_aware, target_file);
        }
        let mut payload = Vec::new();
        let read_result = cancel_aware
            .take(MAX_SYMLINK_TARGET_BYTES + 1)
            .read_to_end(&mut payload);
        drop(target_file);
        read_result.map_err(|read_err| EngineError::from_io(&read_err))?;
        if payload.len() as u64 > MAX_SYMLINK_TARGET_BYTES {
            return Err("符号链接目标过长".to_string().into());
        }
        self.finish_symlink_payload(entry, &payload)
    }

    /// 已有读流的单条落地（顺序流驱动用）
    pub fn extract_entry_stream(
        &self,
        entry: &ContainerEntry,
        reader: &mut dyn Read,
    ) -> Result<EntryOutcome, EngineError> {
        self.extract_entry_inner(entry, Some(reader))
    }

    /// 条目落地的前半段：目录建出来、符号链接建出来、普通文件把目标文件独占新建出来——
    /// 目标已存在（且没要求覆盖）就直接算跳过，不解码。顺序流驱动靠它先知道「跳不跳」
    pub fn open_entry_target(&self, entry: &ContainerEntry) -> Result<EntryTarget, EngineError> {
        let target_path = self.target_path(entry);
        match entry.kind {
            ContainerEntryKind::Dir => {
                writeout::ensure_directory(&target_path).map_err(EngineError::Message)?;
                Ok(EntryTarget::Directory)
            }
            ContainerEntryKind::Symlink => {
                let skipped_link = writeout::create_target_symlink(
                    &target_path,
                    &entry.link_target,
                    self.force_overwrite,
                    &self.skipped_files,
                    self.log.as_ref(),
                )
                .map_err(|link_err| {
                    EngineError::Message(format!(
                        "symlink {}: {}",
                        target_path.to_string_lossy(),
                        gopath::go_io_error_text(&link_err)
                    ))
                })?;
                Ok(if skipped_link {
                    EntryTarget::Skipped
                } else {
                    EntryTarget::LinkCreated
                })
            }
            ContainerEntryKind::File | ContainerEntryKind::SymlinkPayload => {
                writeout::ensure_parent_dir(&target_path)?;
                let opened = writeout::open_target_file(
                    &target_path,
                    entry.file_mode,
                    self.force_overwrite,
                    self.log.as_ref(),
                )?;
                Ok(match opened {
                    TargetFile::Created(target_file) => EntryTarget::File(target_file),
                    TargetFile::Skipped => EntryTarget::Skipped,
                })
            }
        }
    }

    /// 把一个已经建出来的目标文件写完
    pub fn write_entry_stream(
        &self,
        entry: &ContainerEntry,
        reader: &mut dyn Read,
        target_file: std::fs::File,
    ) -> Result<EntryOutcome, EngineError> {
        let mut cancel_aware = CancelAwareReader::new(reader);
        let copy_options = CopyFileOptions {
            expected_size: (entry.size > 0).then_some(entry.size),
            modified: entry.modified,
        };
        writeout::copy_into_file_with_options(
            &mut cancel_aware,
            target_file,
            &self.target_path(entry),
            copy_options,
        )
        .map_err(|io_err| EngineError::from_io(&io_err))?;
        Ok(EntryOutcome::Extracted)
    }

    /// 符号链接载荷条目的收尾：刚建出来的占位文件换成链接，目标就是条目数据。
    /// 目标逃出解压根目录即拒（与 tar 的符号链接同一条安全线）
    pub fn finish_symlink_payload(
        &self,
        entry: &ContainerEntry,
        payload: &[u8],
    ) -> Result<EntryOutcome, EngineError> {
        let link_target = GoStr::from_bytes(payload.to_vec());
        let target_path = self.target_path(entry);
        if super::tarread::is_unsafe_symlink_target(&entry.clean_name, &link_target) {
            let _ = std::fs::remove_file(&target_path);
            return Err(format!(
                "归档含不安全符号链接: {} -> {}",
                entry.clean_name.lossy_text(),
                link_target.lossy_text()
            )
            .into());
        }
        std::fs::remove_file(&target_path)
            .map_err(|remove_err| EngineError::Message(gopath::go_io_error_text(&remove_err)))?;
        writeout::create_symlink(&link_target.to_os_string(), &target_path).map_err(
            |link_err| {
                EngineError::Message(format!(
                    "symlink {}: {}",
                    target_path.to_string_lossy(),
                    gopath::go_io_error_text(&link_err)
                ))
            },
        )?;
        Ok(EntryOutcome::Extracted)
    }

    /// 共享一份计划（顺序流驱动的回调之间传递：[`Self::extract_entry_stream`] 与目标写流各拿一份）
    pub fn new_shared(
        source: &ArchiveSource,
        options: &ExtractOptions,
        entries: &[ContainerEntry],
        log: Logger,
    ) -> Result<Arc<Self>, EngineError> {
        Ok(Arc::new(Self::new(source, options, entries, log)?))
    }

    /// 收尾：报出的那个失败 → 「解压失败: …」；无错但用户已取消 → 取消；否则出统计
    pub fn finish(&self) -> Result<ExtractStats, EngineError> {
        let first_error = self.failures.take();
        let stats = ExtractStats {
            output: self.absolute_root.clone(),
            file_count: self.progress.done_files(),
            size_bytes: self.progress.done_bytes(),
            skipped: self.skipped_files.load(Ordering::SeqCst),
        };
        match first_error {
            Some(EngineError::Cancelled) => Err(EngineError::Cancelled),
            Some(EngineError::Message(error_text)) => {
                Err(EngineError::Message(format!("解压失败: {error_text}")))
            }
            None if cancel::is_cancel_requested() => Err(EngineError::Cancelled),
            None => Ok(stats),
        }
    }

    /// 线程池的工人循环：领下标 → 落地 → 记进度；出错 / 叫停即收工（出错时带着下标记，
    /// 并行里多个条目同时失败时对外报下标最小的那个）
    fn run_worker(&self, entries: &[ContainerEntry]) {
        while !self.stop.load(Ordering::SeqCst) && !cancel::is_cancel_requested() {
            let next_index = self.next_task.fetch_add(1, Ordering::SeqCst);
            let Some(entry) = entries.get(next_index) else {
                return;
            };
            match self.extract_entry(entry) {
                Ok(outcome) => self.note_outcome(entry, outcome),
                Err(entry_err) => {
                    self.fail_entry_at(next_index, entry, entry_err);
                    return;
                }
            }
        }
    }
}

/// 一轮解出的开头：定根 + 启动进度。`all_entries` 决定进度总量（含不进线程池、事后才落地的
/// 条目，如 rar 的硬链接拷贝）
pub fn start_container_extract(
    source: &ArchiveSource,
    options: &ExtractOptions,
    all_entries: &[ContainerEntry],
    log: Logger,
) -> Result<(Arc<ExtractPlan>, ProgressStopper), EngineError> {
    let plan = ExtractPlan::new_shared(source, options, all_entries, log)?;
    let progress_stop = plan.progress.start("解压中");
    Ok((plan, progress_stop))
}

/// 线程池跑一段条目：一个工人在当前线程串行干，多个工人起作用域线程池。
/// `worker_count` 由调用方钳好；进度与收尾由调用方负责
pub fn run_entry_workers(plan: &ExtractPlan, entries: &[ContainerEntry], worker_count: usize) {
    let effective_workers = worker_count.max(1).min(entries.len().max(1));
    if effective_workers <= 1 {
        plan.run_worker(entries);
        return;
    }
    // 建目录的登记处按线程装：带给每个工人线程
    let inherited = writeout::CreatedDirectories::current();
    std::thread::scope(|thread_scope| {
        let spawned: Vec<_> = (1..effective_workers)
            .map(|_| {
                thread_scope.spawn(|| {
                    writeout::CreatedDirectories::carry(inherited.clone(), || {
                        plan.run_worker(entries)
                    })
                })
            })
            .collect();
        plan.run_worker(entries);
        for handle in spawned {
            let _ = handle.join();
        }
    });
}

/// 条目清单解出：一个工人在当前线程串行干，多个工人起作用域线程池。
/// `worker_count` 由调用方钳好（并行的格式按 `--jobs`，顺序流格式传 1）
pub fn extract_container_entries(
    source: &ArchiveSource,
    options: &ExtractOptions,
    entries: Vec<ContainerEntry>,
    worker_count: usize,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let (plan, mut progress_stop) = start_container_extract(source, options, &entries, log)?;
    run_entry_workers(&plan, &entries, worker_count);
    progress_stop.stop();
    plan.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> EngineError {
        EngineError::Message(text.to_string())
    }

    /// 报哪个失败只看归档顺序：后到的下标更小就替换；没有下标的排在带下标的之后、彼此先到先得
    #[test]
    fn failure_record_keeps_the_earliest_entry() {
        let record = FailureRecord::default();
        assert!(record.take().is_none());

        record.record(5, message("f05"));
        record.record(2, message("f02"));
        record.record(7, message("f07"));
        record.record(NO_ENTRY_ORDER, message("开流失败"));
        assert_eq!(record.take(), Some(message("f02")));

        record.record(NO_ENTRY_ORDER, message("取消"));
        record.record(9, message("f09"));
        assert_eq!(record.take(), Some(message("f09")));

        record.record(NO_ENTRY_ORDER, message("先到的"));
        record.record(NO_ENTRY_ORDER, message("后到的"));
        assert_eq!(record.take(), Some(message("先到的")));

        // 下标相同：先到的不被后到的顶掉
        record.record(4, message("first"));
        record.record(4, message("second"));
        assert_eq!(record.take(), Some(message("first")));
    }
}
