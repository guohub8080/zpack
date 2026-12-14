//! zip 写入管线：条目级并行 + 大单文件 128KB 分块并行（字典衔接）+ 魔数 Store 直通 +
//! HSA 运行时降档 + WinZip AES 加密。`core/zip.go` 的 `zipWriteArchive` 的移植——
//! 算法参数与决策纪律照搬（同输入产出确定的归档），编排重写：
//!
//! - 单线程调度 + 工作线程池：主线程按任务顺序派单、按同一顺序写盘，不用 Go 那边的
//!   「产线协程 + 窗口信号量 + 每块一个 channel」。HSA 的降档决策输入照样钉死为本组
//!   「前 k−W 块的累计比值」（派第 k 块前，本组必须已写完第 k−W 块），与线程时序无关；
//! - 分块产物直接写进归档、写完回填 CRC 与尺寸——不拼临时文件（Go 每个大条目落一次盘），
//!   `--temp-dir` 对 zip 不再有用；
//! - 加密大条目也走分块并行（Go 是单线程 deflate 落临时文件再加密）；
//! - 符号链接的目标不存在 / 指向目录、非常规文件：动工前点名报错（Go 是一句 open 失败，
//!   或卡死在管道文件上）。

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc;
use std::time::SystemTime;

use flate2::{Compress, Compression, FlushCompress};

use super::cancel::{self, CancelAwareReader};
use super::collect::{CompressTask, perm_bits};
use super::common::ProgressReporter;
use super::deflate::{
    CHUNK_DICT_BYTES, CombinedCrc, DEFLATE_CHUNK_BYTES, DeflateLevel, chunk_crc, deflate_all,
    deflate_chunk, run_deflate,
};
use super::tarwrite::{
    create_output_file, entry_failure, invalid_name_error, open_source, output_size, read_failure,
};
use super::zipaes::AesEncoder;
use super::zipstore::{EntryMeta, EntrySlot, METHOD_DEFLATE, METHOD_STORE, ZipStore};
use super::{CompressOptions, CompressStats, EngineError, Logger};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 单条目内存缓冲上限 = 分块并行管线触发阈值：超过它的大文件走 128KB 分块并行
/// （业界主流压缩器的 0x40001——256KB+1 即切多线程 deflate）
pub const ENTRY_BUFFER_CAP_BYTES: u64 = 0x40001;

/// 压缩并行度上限：8 个在飞条目的内存预算（长跑不涨内存的界）
pub const COMPRESS_MAX_WORKERS: usize = 8;

/// HSA 降档决策的滞后块数（定值，不随 `--jobs` 变）：第 k 块看「前 k−8 块」写完后的累计比值。
/// Go 那边滞后量 = 当时的窗口长度，换并行度产出会变；这里钉死成常量——同输入跨 `--jobs` 逐字节一致
const HSA_DECISION_LAG: usize = COMPRESS_MAX_WORKERS;

/// HSA 运行时降档检查点：累计未压缩满 30MiB（0x1e00000，业界主流生产者循环值）后开始检查比值
const HSA_MIN_UNCOMP_BYTES: u64 = 0x1e00000;

/// HSA 运行时降档阈值：压缩后 ×100 / 原始 ≥ 99（不可压实证）→ 剩余块降 level 0
const HSA_RATIO_PCT: u64 = 99;

/// 魔数佐证需要读到的文件头长度（最长魔数在偏移 8 + 4 字节）
const ENTRY_HEADER_SNIFF_LEN: usize = 16;

/// 流式拷贝的缓冲（字节）
const STREAM_BUFFER_BYTES: usize = 256 << 10;

/// 在飞（已派出未写出）单子的上界 = 工作线程数 + 这个余量
const WINDOW_EXTRA_SLOTS: u64 = 2;

/// `%PDF` 魔数：首块是它的文件不参与 HSA 运行时降档
const PDF_MAGIC: &[u8; 4] = b"%PDF";

/// WinZip AES 的包装开销（字节）：盐 16 + 密码校验值 2 + 认证码 10
const AES_OVERHEAD_BYTES: u64 = 28;

/// 工作线程异常退出的文案
const WORKER_LOST_TEXT: &str = "zip 压缩线程异常退出";

/// 单子种类对不上的内部错误文案
const UNIT_KIND_MISMATCH_TEXT: &str = "内部错误：工作线程交回的单子种类不符";

/// 已压缩格式的扩展名（High Speed Archiving）：重压无收益，Store 直通
const INCOMPRESSIBLE_EXTENSIONS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".mp4", ".m4v", ".mov", ".mkv", ".avi", ".mp3",
    ".m4a", ".aac", ".flac", ".ogg", ".zip", ".gz", ".bz2", ".xz", ".zst", ".7z", ".rar", ".pdf",
    ".jar", ".dmg", ".iso", ".woff", ".woff2",
];

/// 单条魔数佐证规则：`offset` 处按 `mask` 比对 `prefix`（掩码为空 = 逐字节精确比对）
struct MagicSniff {
    extensions: &'static [&'static str],
    offset: usize,
    prefix: &'static [u8],
    mask: &'static [u8],
}

/// 魔数佐证表：扩展名命中不可压清单后再读文件头比对，对不上仍走 Deflate
/// （防改错扩展名的文件被 Store 放大）
const MAGIC_SNIFFS: &[MagicSniff] = &[
    MagicSniff {
        extensions: &[".jpg", ".jpeg"],
        offset: 0,
        prefix: b"\xff\xd8\xff",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".png"],
        offset: 0,
        prefix: b"\x89PNG",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".gif"],
        offset: 0,
        prefix: b"GIF8",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".webp"],
        offset: 8,
        prefix: b"WEBP",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".avi"],
        offset: 8,
        prefix: b"AVI ",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".mkv"],
        offset: 0,
        prefix: b"\x1aE\xdf\xa3",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".mp4", ".m4v", ".mov", ".m4a"],
        offset: 4,
        prefix: b"ftyp",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".mp3"],
        offset: 0,
        prefix: b"\xff\xe0",
        mask: b"\xff\xe0",
    },
    MagicSniff {
        extensions: &[".mp3", ".aac"],
        offset: 0,
        prefix: b"ID3",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".aac"],
        offset: 0,
        prefix: b"\xff\xf0",
        mask: b"\xff\xf0",
    },
    MagicSniff {
        extensions: &[".ogg"],
        offset: 0,
        prefix: b"OggS",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".flac"],
        offset: 0,
        prefix: b"fLaC",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".zip", ".jar"],
        offset: 0,
        prefix: b"PK\x03\x04",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".gz"],
        offset: 0,
        prefix: b"\x1f\x8b",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".bz2"],
        offset: 0,
        prefix: b"BZh",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".xz"],
        offset: 0,
        prefix: b"\xfd7zXZ",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".zst"],
        offset: 0,
        prefix: b"\x28\xb5\x2f\xfd",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".7z"],
        offset: 0,
        prefix: b"7z\xbc\xaf",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".rar"],
        offset: 0,
        prefix: b"Rar!",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".pdf"],
        offset: 0,
        prefix: b"%PDF",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".woff"],
        offset: 0,
        prefix: b"wOFF",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".woff2"],
        offset: 0,
        prefix: b"wOF2",
        mask: b"",
    },
];

/// 单条魔数规则比对：头太短或对不上都算不命中
fn sniff_matches(sniff: &MagicSniff, header_bytes: &[u8]) -> bool {
    let end = sniff.offset + sniff.prefix.len();
    if end > header_bytes.len() {
        return false; // 头太短读不到魔数：不赌
    }
    sniff
        .prefix
        .iter()
        .enumerate()
        .all(|(byte_idx, &prefix_byte)| {
            let mask_byte = sniff.mask.get(byte_idx).copied().unwrap_or(0xff);
            header_bytes[sniff.offset + byte_idx] & mask_byte == prefix_byte & mask_byte
        })
}

/// High Speed Archiving 判定：扩展名在不可压清单且魔数佐证通过（同扩展名可能有多条规则——
/// 如 mp3 的 ID3 头与帧同步头——任一命中即过；无表项则信任扩展名）→ Store 直通
pub fn decide_store(entry_name: &[u8], header_bytes: &[u8]) -> bool {
    let name_text = String::from_utf8_lossy(entry_name);
    let extension = gopath::ext(&name_text).to_lowercase();
    if !INCOMPRESSIBLE_EXTENSIONS.contains(&extension.as_str()) {
        return false;
    }
    let mut has_sniff_rule = false;
    for sniff in MAGIC_SNIFFS {
        if !sniff.extensions.contains(&extension.as_str()) {
            continue;
        }
        has_sniff_rule = true;
        if sniff_matches(sniff, header_bytes) {
            return true;
        }
    }
    // 有规则但全不命中：扩展名改错的文件，仍走 Deflate
    !has_sniff_rule
}

/// 每条目的压缩路径规划
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryPlan {
    /// 整条目进内存（≤ 缓冲上限）
    Buffered,
    /// 超过缓冲上限且可压：128KB 分块并行
    Chunked,
    /// 超过缓冲上限的 Store 候选：顺序流式
    Streamed,
}

/// 规划好的条目：收集任务 + zip 读取时的实际尺寸
#[derive(Clone, Debug)]
struct PlannedEntry {
    task: CompressTask,
    /// zip 实际读取的字节数（符号链接按目标算）
    size: u64,
    /// 包内条目的权限位与修改时间：解引用的符号链接记目标的（包里是目标的内容）
    perm: u32,
    modified: SystemTime,
    plan: EntryPlan,
    /// 本条目的密码（`--password-table` 逐文件解析后；None = 明文）
    password: Option<String>,
    /// 首块不是 `%PDF`：才有 HSA 运行时降档的资格
    hsa_eligible: bool,
}

/// 全量规划（含符号链接解析与大文件的魔数预读）；必错的输入在这里就拦下
fn plan_entries(
    options: &CompressOptions,
    tasks: &[CompressTask],
) -> Result<Vec<PlannedEntry>, EngineError> {
    tasks.iter().map(|task| plan_entry(options, task)).collect()
}

fn plan_entry(options: &CompressOptions, task: &CompressTask) -> Result<PlannedEntry, EngineError> {
    if task.is_irregular {
        return Err(EngineError::Message(format!(
            "非常规文件，无法打包: {}",
            task.display_path()
        )));
    }
    let entry_name = task.entry_name.as_bytes();
    if std::str::from_utf8(entry_name).is_err() {
        return Err(EngineError::Message(format!(
            "写入文件失败: {}",
            invalid_name_error(entry_name, "zip")
        )));
    }
    let source_path = Path::new(&task.source_path);
    // zip 解引用符号链接：目标读得到、且不是目录，才打包得进去
    let (size, perm, modified) = if task.is_symlink {
        let target = std::fs::read_link(source_path).map_err(|io_err| {
            EngineError::Message(format!(
                "写入文件失败: {}",
                gopath::go_path_error_os("readlink", source_path.as_os_str(), &io_err)
            ))
        })?;
        let target_metadata = std::fs::metadata(source_path).map_err(|_| {
            EngineError::Message(format!(
                "符号链接的目标不存在，无法打包进 zip: {} -> {}",
                task.display_path(),
                target.to_string_lossy()
            ))
        })?;
        if target_metadata.is_dir() {
            return Err(EngineError::Message(format!(
                "符号链接指向目录，无法打包进 zip: {} -> {}",
                task.display_path(),
                target.to_string_lossy()
            )));
        }
        // 包里是目标的内容，权限位与修改时间也记目标的——链接自身的权限位没有意义
        // （Linux 上一律 777，按它落盘就是一个谁都能写的文件）
        (
            target_metadata.len(),
            perm_bits(&target_metadata),
            target_metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        )
    } else {
        (task.size, task.perm, task.modified)
    };
    let header = read_header(source_path)?;
    let plan = if size <= ENTRY_BUFFER_CAP_BYTES {
        EntryPlan::Buffered
    } else if options.level == 0 || decide_store(entry_name, &header) {
        EntryPlan::Streamed
    } else {
        EntryPlan::Chunked
    };
    Ok(PlannedEntry {
        task: task.clone(),
        size,
        perm,
        modified,
        plan,
        password: resolve_entry_password(options, entry_name),
        hsa_eligible: !header.starts_with(PDF_MAGIC),
    })
}

/// 逐条目的密码：密码表命中的用它，没命中回退整档密码；空串 = 明文
fn resolve_entry_password(options: &CompressOptions, entry_name: &[u8]) -> Option<String> {
    let password = options
        .password_resolver
        .as_ref()
        .and_then(|resolver| resolver.resolve(&GoStr::from_bytes(entry_name.to_vec())))
        .unwrap_or_else(|| options.password.clone());
    (!password.is_empty()).then_some(password)
}

/// 读文件头 16 字节（魔数佐证 / `%PDF` 判定）；文件比这短就有多长读多长
fn read_header(source_path: &Path) -> Result<Vec<u8>, EngineError> {
    let mut source_file = open_source(source_path).map_err(entry_failure)?;
    let mut header = vec![0u8; ENTRY_HEADER_SNIFF_LEN];
    let mut read_len = 0usize;
    while read_len < header.len() {
        match source_file.read(&mut header[read_len..]) {
            Ok(0) => break,
            Ok(count) => read_len += count,
            Err(io_err) if io_err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(io_err) => return Err(entry_failure(read_failure(source_path, io_err))),
        }
    }
    header.truncate(read_len);
    Ok(header)
}

/// 派给工作线程的一个单子
struct WorkUnit {
    unit_id: u64,
    kind: UnitKind,
}

/// 单子的两种活
enum UnitKind {
    /// 整条目压缩（≤ 缓冲上限）：产出可直接入包的字节
    Buffered {
        task: CompressTask,
        level: DeflateLevel,
        password: Option<String>,
    },
    /// 大文件的一个分片
    Chunk {
        source_path: std::ffi::OsString,
        offset: u64,
        length: usize,
        is_last: bool,
        level: DeflateLevel,
    },
}

/// 工作线程交回的产物
enum UnitOutput {
    /// 整条目：包内字节（加密过的已是密文）+ 内层方法 + 原始 CRC / 尺寸
    Buffered {
        data: Vec<u8>,
        method: u16,
        crc: u32,
        uncompressed: u64,
    },
    /// 整条目读下来超过了缓冲上限（收集之后文件变大了）：主线程改走流式
    Grew,
    /// 分片：压缩字节 + 原始数据的 CRC / 字节数
    Chunk {
        compressed: Vec<u8>,
        crc: u32,
        raw_len: usize,
    },
}

type UnitResult = Result<UnitOutput, EngineError>;

/// 分块条目的装配状态（HSA 决策的输入）
#[derive(Debug)]
struct GroupState {
    chunk_count: usize,
    /// 各块的单号（派单时记下）
    unit_ids: Vec<u64>,
    /// `snapshots[j]` = 写完前 j 块之后的（未压缩, 已压缩）累计字节数
    snapshots: Vec<(u64, u64)>,
    /// 已判定不可压：余下的块降 level 0
    downgraded: bool,
}

impl GroupState {
    fn new(chunk_count: usize) -> Self {
        GroupState {
            chunk_count,
            unit_ids: Vec::with_capacity(chunk_count),
            snapshots: Vec::with_capacity(chunk_count),
            downgraded: false,
        }
    }

    fn written_chunks(&self) -> usize {
        self.snapshots.len()
    }

    /// 写完一块：累计值推进
    fn push_written(&mut self, raw_len: u64, compressed_len: u64) {
        let (uncompressed, compressed) = self.snapshots.last().copied().unwrap_or((0, 0));
        self.snapshots
            .push((uncompressed + raw_len, compressed + compressed_len));
    }
}

/// 单线程调度器：按任务顺序派单、按同一顺序写盘
struct Orchestrator {
    /// 各工作线程的派单通道（轮转派单：第 n 个单子给第 n % 线程数 个线程，每线程至多排一件）
    worker_senders: Vec<mpsc::SyncSender<WorkUnit>>,
    results: mpsc::Receiver<(u64, UnitResult)>,
    /// 乱序到达的结果（按单号排）
    pending: BTreeMap<u64, UnitResult>,
    worker_count: usize,
    level: DeflateLevel,
    output_path: String,
    entries: Vec<PlannedEntry>,
    groups: Vec<GroupState>,
    /// 派单游标：(任务下标, 块下标)
    dispatch_task: usize,
    dispatch_chunk: usize,
    /// 已派出的单子数 / 已写完的单子数——两者之差是在飞单子数
    dispatched_count: u64,
    written_count: u64,
    /// 各整条目任务的单号（派单时记下，写盘时按它取结果）
    buffered_unit_ids: Vec<u64>,
}

impl Orchestrator {
    fn new(
        worker_count: usize,
        level: DeflateLevel,
        output_path: String,
        entries: Vec<PlannedEntry>,
    ) -> Self {
        let (result_sender, results) = mpsc::channel::<(u64, UnitResult)>();
        let mut worker_senders = Vec::new();
        for _ in 0..worker_count {
            // 每个线程至多排一件活：在飞的单子有界（线程数 × 2），内存不随输入涨
            let (job_sender, job_receiver) = mpsc::sync_channel::<WorkUnit>(1);
            let thread_results = result_sender.clone();
            std::thread::spawn(move || zip_worker(job_receiver, thread_results));
            worker_senders.push(job_sender);
        }
        // 线程各留一个克隆，原句柄丢掉：全部线程结束时接收端才报 Disconnected
        drop(result_sender);
        let groups = entries
            .iter()
            .map(|entry| GroupState::new(chunk_count_of(entry.size)))
            .collect();
        Orchestrator {
            worker_senders,
            results,
            pending: BTreeMap::new(),
            worker_count,
            level,
            output_path,
            buffered_unit_ids: vec![0; entries.len()],
            entries,
            groups,
            dispatch_task: 0,
            dispatch_chunk: 0,
            dispatched_count: 0,
            written_count: 0,
        }
    }

    /// 逐条写 + 收尾。出错时线程照常收工（交回的产物没人收，做完手头的活就退出）
    fn run(
        mut self,
        mut store: ZipStore<&mut File>,
        progress: &ProgressReporter,
    ) -> Result<(), EngineError> {
        let outcome = self.write_entries(&mut store, progress);
        self.shutdown();
        outcome?;
        // 全部条目落盘后收尾：中央目录 + EOCD
        store
            .finish()
            .map(|_| ())
            .map_err(|io_err| self.io_failure("写入 zip 失败", io_err))
    }

    /// 工作线程收工：关派单通道，丢掉接收端
    fn shutdown(&mut self) {
        self.worker_senders.clear();
        self.pending.clear();
        self.results = mpsc::channel().1;
    }

    fn write_entries(
        &mut self,
        store: &mut ZipStore<&mut File>,
        progress: &ProgressReporter,
    ) -> Result<(), EngineError> {
        let mut rng = rand::rng();
        for task_idx in 0..self.entries.len() {
            if cancel::is_cancel_requested() {
                return Err(EngineError::Cancelled);
            }
            self.fill_window()?;
            let entry = self.entries[task_idx].clone();
            match entry.plan {
                EntryPlan::Streamed => self.write_streamed_store(store, &entry, &mut rng)?,
                EntryPlan::Buffered => match self.take_result(self.buffered_unit_ids[task_idx])? {
                    UnitOutput::Buffered {
                        data,
                        method,
                        crc,
                        uncompressed,
                    } => self.write_buffered(store, &entry, &data, method, crc, uncompressed)?,
                    // 收集之后文件变大了：流式 deflate 到 EOF（密码照加）
                    UnitOutput::Grew => self.write_streamed_deflate(store, &entry, &mut rng)?,
                    UnitOutput::Chunk { .. } => {
                        return Err(EngineError::Message(UNIT_KIND_MISMATCH_TEXT.to_string()));
                    }
                },
                EntryPlan::Chunked => self.write_chunked(store, task_idx, &entry, &mut rng)?,
            }
            progress.add_done_file();
            progress.add_done_bytes(entry.size as i64);
        }
        Ok(())
    }

    /// 把窗口填满：在飞单子数不到上限、且 HSA 纪律允许时继续派
    fn fill_window(&mut self) -> Result<(), EngineError> {
        let window = self.worker_count as u64 + WINDOW_EXTRA_SLOTS;
        while self.dispatch_task < self.entries.len()
            && self.dispatched_count - self.written_count < window
        {
            let task_idx = self.dispatch_task;
            match self.entries[task_idx].plan {
                // 顺序流式的条目不派单：轮到它时主线程自己写
                EntryPlan::Streamed => self.dispatch_task += 1,
                EntryPlan::Buffered => {
                    let entry = self.entries[task_idx].clone();
                    let unit_id = self.send_unit(UnitKind::Buffered {
                        task: entry.task,
                        level: self.level,
                        password: entry.password,
                    })?;
                    self.buffered_unit_ids[task_idx] = unit_id;
                    self.dispatch_task += 1;
                }
                EntryPlan::Chunked => {
                    let chunk_idx = self.dispatch_chunk;
                    // 决策输入 = 前 k−LAG 块写完后的累计：快照还没到就不派这一块
                    if chunk_idx >= HSA_DECISION_LAG
                        && self.groups[task_idx].written_chunks() < chunk_idx - HSA_DECISION_LAG + 1
                    {
                        break;
                    }
                    let chunk_level = self.decide_chunk_level(task_idx, chunk_idx);
                    let entry = &self.entries[task_idx];
                    let chunk_offset = chunk_idx as u64 * DEFLATE_CHUNK_BYTES as u64;
                    let unit_id = self.send_unit(UnitKind::Chunk {
                        source_path: entry.task.source_path.clone(),
                        offset: chunk_offset,
                        length: DEFLATE_CHUNK_BYTES.min((entry.size - chunk_offset) as usize),
                        is_last: chunk_idx + 1 == self.groups[task_idx].chunk_count,
                        level: chunk_level,
                    })?;
                    self.groups[task_idx].unit_ids.push(unit_id);
                    self.dispatch_chunk += 1;
                    if self.dispatch_chunk == self.groups[task_idx].chunk_count {
                        self.dispatch_chunk = 0;
                        self.dispatch_task += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// 第 k 块的档位：本组有降档资格、且前 k−LAG 块的累计比值已过线，就把余下的块降 level 0。
    /// 决策只看这段累计——同输入必然同决策，与线程快慢、线程数都无关
    fn decide_chunk_level(&mut self, task_idx: usize, chunk_idx: usize) -> DeflateLevel {
        let hsa_eligible = self.entries[task_idx].hsa_eligible;
        let group = &mut self.groups[task_idx];
        if chunk_idx >= HSA_DECISION_LAG && !group.downgraded {
            let snapshot = group.snapshots[chunk_idx - HSA_DECISION_LAG];
            if hsa_downgrade_due(hsa_eligible, snapshot) {
                group.downgraded = true;
            }
        }
        if group.downgraded { 0 } else { self.level }
    }

    /// 派一个单子（阻塞到对应线程腾出位置），返回单号
    fn send_unit(&mut self, kind: UnitKind) -> Result<u64, EngineError> {
        let unit_id = self.dispatched_count;
        let unit = WorkUnit { unit_id, kind };
        let sender = &self.worker_senders[unit_id as usize % self.worker_count];
        sender
            .send(unit)
            .map_err(|_| EngineError::Message(WORKER_LOST_TEXT.to_string()))?;
        self.dispatched_count += 1;
        Ok(unit_id)
    }

    /// 取某个单子的产物（没到就等；比它先到的别家的先存着）
    fn take_result(&mut self, unit_id: u64) -> Result<UnitOutput, EngineError> {
        loop {
            if let Some(result) = self.pending.remove(&unit_id) {
                self.written_count += 1;
                return result;
            }
            let (arrived_id, result) = self
                .results
                .recv()
                .map_err(|_| EngineError::Message(WORKER_LOST_TEXT.to_string()))?;
            if arrived_id == unit_id {
                self.written_count += 1;
                return result;
            }
            self.pending.insert(arrived_id, result);
        }
    }
}

/// HSA 运行时降档判定（纯函数）：本组有资格，且这段累计已满 30MiB、压缩后仍 ≥ 原始的 99%
/// （不可压实证）→ 该降档
fn hsa_downgrade_due(hsa_eligible: bool, snapshot: (u64, u64)) -> bool {
    let (uncompressed, compressed) = snapshot;
    hsa_eligible
        && uncompressed >= HSA_MIN_UNCOMP_BYTES
        && compressed * 100 >= uncompressed * HSA_RATIO_PCT
}

/// 大文件的分块数
fn chunk_count_of(size: u64) -> usize {
    size.div_ceil(DEFLATE_CHUNK_BYTES as u64) as usize
}

/// 工作线程：拿到单子就做，做完交回
fn zip_worker(jobs: mpsc::Receiver<WorkUnit>, results: mpsc::Sender<(u64, UnitResult)>) {
    for unit in jobs {
        // 工作线程 panic 不能让主线程干等（单子永远不到 = 死锁）：接住，按失败交回
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_unit(&unit)))
            .unwrap_or_else(|_| Err(EngineError::Message(WORKER_LOST_TEXT.to_string())));
        if results.send((unit.unit_id, outcome)).is_err() {
            return;
        }
    }
}

/// 做一个单子
fn run_unit(unit: &WorkUnit) -> UnitResult {
    if cancel::is_cancel_requested() {
        return Err(EngineError::Cancelled);
    }
    match &unit.kind {
        UnitKind::Buffered {
            task,
            level,
            password,
        } => compress_buffered_unit(task, *level, password.as_deref()),
        UnitKind::Chunk {
            source_path,
            offset,
            length,
            is_last,
            level,
        } => compress_chunk_unit(source_path, *offset, *length, *is_last, *level),
    }
}

/// 整条目压缩：读魔数定 Store / Deflate，产出可直接入包的字节（带密码的在这里就加密）。
/// 只读「缓冲上限 + 1」字节，读到上限之外就交 `Grew`（主线程改走流式）
fn compress_buffered_unit(
    task: &CompressTask,
    level: DeflateLevel,
    password: Option<&str>,
) -> UnitResult {
    let source_path = Path::new(&task.source_path);
    let raw = read_up_to(source_path, ENTRY_BUFFER_CAP_BYTES + 1)?;
    if raw.len() as u64 > ENTRY_BUFFER_CAP_BYTES {
        return Ok(UnitOutput::Grew);
    }
    let uncompressed = raw.len() as u64;
    let crc = chunk_crc(&raw);
    let (method, payload) = if level == 0 || decide_store(task.entry_name.as_bytes(), &raw) {
        (METHOD_STORE, raw)
    } else {
        (
            METHOD_DEFLATE,
            deflate_all(&raw, level).map_err(deflate_failure)?,
        )
    };
    let data = match password {
        Some(password) => encrypt_packed(payload, password.as_bytes()),
        None => payload,
    };
    Ok(UnitOutput::Buffered {
        data,
        method,
        crc,
        uncompressed,
    })
}

/// 整段加密并打包成「盐 + 校验值 + 密文 + 认证码」
fn encrypt_packed(mut payload: Vec<u8>, password: &[u8]) -> Vec<u8> {
    let mut encoder = AesEncoder::new(password, &mut rand::rng());
    encoder.encrypt(&mut payload);
    let mut packed = Vec::with_capacity(AES_OVERHEAD_BYTES as usize + payload.len());
    packed.extend_from_slice(&encoder.header());
    packed.extend_from_slice(&payload);
    packed.extend_from_slice(&encoder.finish());
    packed
}

/// 从源文件读至多 `limit` 字节
fn read_up_to(source_path: &Path, limit: u64) -> Result<Vec<u8>, EngineError> {
    let mut source_file = open_source(source_path).map_err(entry_failure)?;
    let mut reader = CancelAwareReader::new(&mut source_file);
    let mut data = Vec::with_capacity(limit.min(STREAM_BUFFER_BYTES as u64) as usize);
    let mut remaining = limit;
    let mut buffer = vec![0u8; STREAM_BUFFER_BYTES];
    while remaining > 0 {
        let wanted = buffer.len().min(remaining as usize);
        let read_len = reader
            .read(&mut buffer[..wanted])
            .map_err(|io_err| entry_failure(read_failure(source_path, io_err)))?;
        if read_len == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read_len]);
        remaining -= read_len as u64;
    }
    Ok(data)
}

/// 大文件的一个分片：按 offset / length 从源文件读出独立压缩，预置前块尾部 ≤32KB 字典
fn compress_chunk_unit(
    source_path: &OsStr,
    offset: u64,
    length: usize,
    is_last: bool,
    level: DeflateLevel,
) -> UnitResult {
    let source_path = Path::new(source_path);
    let mut source_file = open_source(source_path).map_err(entry_failure)?;
    let mut chunk_data = vec![0u8; length];
    read_exact_at(&mut source_file, offset, &mut chunk_data, source_path)?;
    let mut dictionary = Vec::new();
    if offset > 0 {
        // 跨块字典衔接：读本块之前 ≤32KB 作预置字典
        let dict_len = (CHUNK_DICT_BYTES as u64).min(offset) as usize;
        dictionary = vec![0u8; dict_len];
        read_exact_at(
            &mut source_file,
            offset - dict_len as u64,
            &mut dictionary,
            source_path,
        )?;
    }
    let compressed =
        deflate_chunk(&chunk_data, level, is_last, &dictionary).map_err(deflate_failure)?;
    Ok(UnitOutput::Chunk {
        compressed,
        crc: chunk_crc(&chunk_data),
        raw_len: length,
    })
}

/// 定位读取恰好一段：读不满说明源文件在压缩期间被改动（报错不硬拼，CRC / 尺寸才不会错）
fn read_exact_at(
    source_file: &mut File,
    offset: u64,
    buffer: &mut [u8],
    source_path: &Path,
) -> Result<(), EngineError> {
    source_file
        .seek(SeekFrom::Start(offset))
        .map_err(|io_err| entry_failure(read_failure(source_path, io_err)))?;
    let mut reader = CancelAwareReader::new(source_file);
    let mut filled = 0usize;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => {
                return Err(EngineError::Message(format!(
                    "源文件在压缩期间被改动（变短了）: {}",
                    source_path.to_string_lossy()
                )));
            }
            Ok(count) => filled += count,
            Err(io_err) => return Err(entry_failure(read_failure(source_path, io_err))),
        }
    }
    Ok(())
}

fn deflate_failure(io_err: std::io::Error) -> EngineError {
    if cancel::is_cancel_error(&io_err) {
        EngineError::Cancelled
    } else {
        EngineError::Message(format!("压缩失败: {io_err}"))
    }
}

/// zip 写入管线入口（`compress` 的 zip 分支；`tasks` 已收集并校验）
pub fn compress_zip(
    options: &CompressOptions,
    tasks: &[CompressTask],
    log: Logger,
) -> Result<CompressStats, EngineError> {
    compress_planned(options, plan_entries(options, tasks)?, log)
}

/// 写入已规划好的条目；中途失败删半成品
fn compress_planned(
    options: &CompressOptions,
    entries: Vec<PlannedEntry>,
    log: Logger,
) -> Result<CompressStats, EngineError> {
    let file_count = entries.len();
    let progress = ProgressReporter::new(file_count as i64, 0, log);
    progress.set_input_bytes(entries.iter().map(|entry| entry.size as i64).sum());
    let mut stopper = progress.start("压缩中");
    let outcome = (|| {
        let mut output_file = create_output_file(&options.output)
            .map_err(|io_err| EngineError::Message(format!("创建 zip 失败: {io_err}")))?;
        let store = ZipStore::new(&mut output_file, options.comment.as_bytes())
            .map_err(|io_err| EngineError::Message(io_err.to_string()))?;
        let worker_count = options.jobs.clamp(1, COMPRESS_MAX_WORKERS);
        Orchestrator::new(worker_count, options.level, options.output.clone(), entries)
            .run(store, &progress)
    })();
    stopper.stop();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&options.output); // 文件句柄已随上面的块结束关闭
    }
    outcome?;
    Ok(CompressStats {
        archive: options.output.clone(),
        file_count,
        size_bytes: output_size(&options.output)?,
    })
}

/// 条目头的固定部分
fn entry_meta(entry: &PlannedEntry, method: u16) -> EntryMeta {
    EntryMeta {
        name: entry.task.entry_name.as_bytes().to_vec(),
        method,
        encrypted: entry.password.is_some(),
        perm: entry.perm,
        modified: entry.modified,
    }
}

/// 打开本条目的加密流（有密码才有）
fn open_encoder(entry: &PlannedEntry, rng: &mut impl rand::Rng) -> Option<AesEncoder> {
    entry
        .password
        .as_deref()
        .map(|password| AesEncoder::new(password.as_bytes(), rng))
}

/// AE-2 的 CRC 恒为 0（完整性靠认证码）
fn header_crc(entry: &PlannedEntry, crc: u32) -> u32 {
    if entry.password.is_some() { 0 } else { crc }
}

/// 条目写盘：主线程自己的活
impl Orchestrator {
    /// 写盘的 io::Error → 对外文案（取消检查点转成 `Cancelled`；系统错误按归档路径报）
    fn io_failure(&self, label: &str, io_err: std::io::Error) -> EngineError {
        if cancel::is_cancel_error(&io_err) {
            return EngineError::Cancelled;
        }
        if io_err.raw_os_error().is_some() {
            return EngineError::Message(format!(
                "{label}: {}",
                gopath::go_path_error("write", &self.output_path, &io_err)
            ));
        }
        EngineError::Message(format!("{label}: {io_err}"))
    }

    /// 写局部头
    fn begin(
        &self,
        store: &mut ZipStore<&mut File>,
        entry: &PlannedEntry,
        method: u16,
        size_hint: u64,
    ) -> Result<EntrySlot, EngineError> {
        store
            .begin_entry(entry_meta(entry, method), size_hint)
            .map_err(|io_err| self.io_failure("写入文件失败", io_err))
    }

    /// 追加条目数据
    fn put(&self, store: &mut ZipStore<&mut File>, bytes: &[u8]) -> Result<(), EngineError> {
        store
            .write_data(bytes)
            .map_err(|io_err| self.io_failure("写入文件失败", io_err))
    }

    /// 条目收口：回填 CRC / 尺寸
    fn end(
        &self,
        store: &mut ZipStore<&mut File>,
        slot: EntrySlot,
        entry: &PlannedEntry,
        crc: u32,
        uncompressed: u64,
        compressed: u64,
    ) -> Result<(), EngineError> {
        store
            .end_entry(slot, header_crc(entry, crc), uncompressed, compressed)
            .map_err(|io_err| self.io_failure("写入文件失败", io_err))
    }

    /// 加密条目先写 AES 头（盐 + 密码校验值），返回写掉的字节数
    fn put_aes_header(
        &self,
        store: &mut ZipStore<&mut File>,
        encoder: &AesEncoder,
    ) -> Result<u64, EngineError> {
        let header = encoder.header();
        self.put(store, &header)?;
        Ok(header.len() as u64)
    }

    /// 读完源文件的一块；EOF / 读失败 / 取消各有各的去处
    fn read_chunk(
        &self,
        reader: &mut CancelAwareReader<'_, File>,
        source_path: &Path,
        buffer: &mut [u8],
    ) -> Result<usize, EngineError> {
        reader
            .read(buffer)
            .map_err(|io_err| entry_failure(read_failure(source_path, io_err)))
    }

    /// 整条目：字节现成，直接入包
    fn write_buffered(
        &mut self,
        store: &mut ZipStore<&mut File>,
        entry: &PlannedEntry,
        data: &[u8],
        method: u16,
        crc: u32,
        uncompressed: u64,
    ) -> Result<(), EngineError> {
        let slot = self.begin(store, entry, method, uncompressed)?;
        self.put(store, data)?;
        self.end(store, slot, entry, crc, uncompressed, data.len() as u64)
    }

    /// 顺序流式的 Store 条目（不可压的大文件）：原样拷贝，有密码就在路上加密
    fn write_streamed_store(
        &mut self,
        store: &mut ZipStore<&mut File>,
        entry: &PlannedEntry,
        rng: &mut impl rand::Rng,
    ) -> Result<(), EngineError> {
        let slot = self.begin(store, entry, METHOD_STORE, entry.size)?;
        let mut encoder = open_encoder(entry, rng);
        let mut overhead = 0u64;
        if let Some(stream_encoder) = &encoder {
            overhead += self.put_aes_header(store, stream_encoder)?;
        }
        let source_path = Path::new(&entry.task.source_path);
        let mut source_file = open_source(source_path).map_err(entry_failure)?;
        let mut reader = CancelAwareReader::new(&mut source_file);
        let mut crc = crc32fast::Hasher::new();
        let mut total = 0u64;
        let mut buffer = vec![0u8; STREAM_BUFFER_BYTES];
        loop {
            let read_len = self.read_chunk(&mut reader, source_path, &mut buffer)?;
            if read_len == 0 {
                break;
            }
            crc.update(&buffer[..read_len]);
            total += read_len as u64;
            if let Some(stream_encoder) = &mut encoder {
                stream_encoder.encrypt(&mut buffer[..read_len]);
            }
            self.put(store, &buffer[..read_len])?;
        }
        if let Some(stream_encoder) = encoder {
            let auth_code = stream_encoder.finish();
            self.put(store, &auth_code)?;
            overhead += auth_code.len() as u64;
        }
        let crc_value = crc.finalize();
        self.end(store, slot, entry, crc_value, total, total + overhead)
    }

    /// 流式 deflate（收集之后变大的文件）：压到 EOF 为止，有密码就在路上加密
    fn write_streamed_deflate(
        &mut self,
        store: &mut ZipStore<&mut File>,
        entry: &PlannedEntry,
        rng: &mut impl rand::Rng,
    ) -> Result<(), EngineError> {
        let source_path = Path::new(&entry.task.source_path);
        let current_size =
            std::fs::metadata(source_path).map_or(entry.size, |metadata| metadata.len());
        let slot = self.begin(store, entry, METHOD_DEFLATE, current_size)?;
        let mut compressor = Compress::new(Compression::new(self.level), false);
        let mut encoder = open_encoder(entry, rng);
        let mut overhead = 0u64;
        if let Some(stream_encoder) = &encoder {
            overhead += self.put_aes_header(store, stream_encoder)?;
        }
        let mut source_file = open_source(source_path).map_err(entry_failure)?;
        let mut reader = CancelAwareReader::new(&mut source_file);
        let mut crc = crc32fast::Hasher::new();
        let mut total = 0u64;
        let mut compressed_total = 0u64;
        let mut buffer = vec![0u8; STREAM_BUFFER_BYTES];
        let mut scratch = Vec::with_capacity(STREAM_BUFFER_BYTES);
        loop {
            let read_len = self.read_chunk(&mut reader, source_path, &mut buffer)?;
            if read_len == 0 {
                break;
            }
            crc.update(&buffer[..read_len]);
            total += read_len as u64;
            scratch.clear();
            run_deflate(
                &mut compressor,
                &buffer[..read_len],
                FlushCompress::None,
                &mut scratch,
            )
            .map_err(deflate_failure)?;
            if let Some(stream_encoder) = &mut encoder {
                stream_encoder.encrypt(&mut scratch);
            }
            self.put(store, &scratch)?;
            compressed_total += scratch.len() as u64;
        }
        scratch.clear();
        run_deflate(&mut compressor, &[], FlushCompress::Finish, &mut scratch)
            .map_err(deflate_failure)?;
        if let Some(stream_encoder) = &mut encoder {
            stream_encoder.encrypt(&mut scratch);
        }
        self.put(store, &scratch)?;
        compressed_total += scratch.len() as u64;
        if let Some(stream_encoder) = encoder {
            let auth_code = stream_encoder.finish();
            self.put(store, &auth_code)?;
            overhead += auth_code.len() as u64;
        }
        let crc_value = crc.finalize();
        self.end(
            store,
            slot,
            entry,
            crc_value,
            total,
            compressed_total + overhead,
        )
    }

    /// 分块并行的大文件：按序收各块的产物，路上加密，CRC 拼合；每写完一块让派单往前走
    /// （HSA 纪律看的就是本组已写完的块数）
    fn write_chunked(
        &mut self,
        store: &mut ZipStore<&mut File>,
        task_idx: usize,
        entry: &PlannedEntry,
        rng: &mut impl rand::Rng,
    ) -> Result<(), EngineError> {
        let slot = self.begin(store, entry, METHOD_DEFLATE, entry.size)?;
        let mut encoder = open_encoder(entry, rng);
        let mut overhead = 0u64;
        if let Some(stream_encoder) = &encoder {
            overhead += self.put_aes_header(store, stream_encoder)?;
        }
        let mut crc = CombinedCrc::new();
        let mut compressed_total = 0u64;
        let chunk_count = self.groups[task_idx].chunk_count;
        for chunk_idx in 0..chunk_count {
            let unit_id = self.groups[task_idx].unit_ids[chunk_idx];
            let (mut compressed, chunk_crc, raw_len) = match self.take_result(unit_id)? {
                UnitOutput::Chunk {
                    compressed,
                    crc,
                    raw_len,
                } => (compressed, crc, raw_len),
                _ => return Err(EngineError::Message(UNIT_KIND_MISMATCH_TEXT.to_string())),
            };
            if let Some(stream_encoder) = &mut encoder {
                stream_encoder.encrypt(&mut compressed);
            }
            self.put(store, &compressed)?;
            compressed_total += compressed.len() as u64;
            crc.push(chunk_crc, raw_len);
            self.groups[task_idx].push_written(raw_len as u64, compressed.len() as u64);
            self.fill_window()?;
        }
        if let Some(stream_encoder) = encoder {
            let auth_code = stream_encoder.finish();
            self.put(store, &auth_code)?;
            overhead += auth_code.len() as u64;
        }
        let (crc_value, uncompressed) = crc.finish();
        self.end(
            store,
            slot,
            entry,
            crc_value,
            uncompressed,
            compressed_total + overhead,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs::Permissions;
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    use zip::CompressionMethod;

    use super::*;
    use crate::archive::passtable::PasswordTable;
    use crate::archive::zipread::WRONG_PASSWORD_TEXT;
    use crate::archive::zipstore::{MAX_COMMENT_BYTES, METHOD_AES};
    use crate::archive::{ExtractOptions, collect_for_compress, compress, extract, test_archive};

    /// 1 MiB
    const MEBIBYTE: usize = 1 << 20;

    /// EOCD 记录的本体长度（不含注释）
    const EOCD_BYTES: usize = 22;

    /// 通用位标志里的 UTF-8 位（EFS）
    const FLAG_UTF8: u16 = 0x0800;

    /// 通用位标志里的加密位
    const FLAG_ENCRYPTED: u16 = 0x0001;

    /// 通用位标志里的数据描述符位（本工具不用数据描述符）
    const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;

    /// 确定的伪随机字节（xorshift64 的低字节：不可压）
    fn random_bytes(len: usize, seed: u64) -> Vec<u8> {
        let mut state = seed | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    /// 确定的可压文本（整行大量重复，行号递增）
    fn text_bytes(len: usize) -> Vec<u8> {
        let mut text = Vec::with_capacity(len + 64);
        let mut line_idx = 0usize;
        while text.len() < len {
            text.extend_from_slice(
                format!("第 {line_idx} 行 the quick brown fox jumps over the lazy dog 中文内容\n")
                    .as_bytes(),
            );
            line_idx += 1;
        }
        text.truncate(len);
        text
    }

    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("zpack-zipwrite-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            ScratchDir(dir)
        }

        fn path(&self, relative: &str) -> String {
            self.0.join(relative).to_string_lossy().into_owned()
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 缺省入参：level 6、4 线程
    fn options(inputs: Vec<String>, output: &str) -> CompressOptions {
        CompressOptions {
            inputs,
            output: output.to_string(),
            excludes: Vec::new(),
            level: 6,
            jobs: 4,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        }
    }

    /// 收集 + 写 zip（静默）
    fn run(options: &CompressOptions) -> CompressStats {
        compress_zip(options, &collect_for_compress(options, None).unwrap(), None).unwrap()
    }

    /// 收集 + 写 zip 的失败文案
    fn run_err(options: &CompressOptions) -> String {
        compress_zip(options, &collect_for_compress(options, None).unwrap(), None)
            .unwrap_err()
            .to_string()
    }

    fn read_u16_at(archive: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes(archive[offset..offset + 2].try_into().unwrap())
    }

    /// 归档尾 EOCD 记录的起点
    fn eocd_offset(archive: &[u8]) -> usize {
        let mut offset = archive.len() - EOCD_BYTES;
        while !archive[offset..].starts_with(b"PK\x05\x06") {
            offset -= 1;
        }
        offset
    }

    /// 中央目录逐条：名字 / 通用位标志 / 压缩法（按 EOCD 里的起点与条数走）
    fn central_entries(archive: &[u8]) -> Vec<(String, u16, u16)> {
        let eocd = eocd_offset(archive);
        let entry_count = read_u16_at(archive, eocd + 10);
        let mut offset =
            u32::from_le_bytes(archive[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        let mut entries = Vec::with_capacity(entry_count as usize);
        for _ in 0..entry_count {
            assert!(
                archive[offset..].starts_with(b"PK\x01\x02"),
                "偏移 {offset} 不是中央目录头"
            );
            let name_len = usize::from(read_u16_at(archive, offset + 28));
            let extra_len = usize::from(read_u16_at(archive, offset + 30));
            let comment_len = usize::from(read_u16_at(archive, offset + 32));
            let name =
                String::from_utf8_lossy(&archive[offset + 46..offset + 46 + name_len]).into_owned();
            entries.push((
                name,
                read_u16_at(archive, offset + 8),
                read_u16_at(archive, offset + 10),
            ));
            offset += 46 + name_len + extra_len + comment_len;
        }
        entries
    }

    /// 某条目在局部头之后的数据起点（本工具不写数据描述符，局部头里的尺寸是真值）
    fn local_data_offset(archive: &[u8], wanted_name: &str) -> usize {
        let mut offset = 0usize;
        loop {
            assert!(
                archive[offset..].starts_with(b"PK\x03\x04"),
                "偏移 {offset} 不是局部头"
            );
            let name_len = usize::from(read_u16_at(archive, offset + 26));
            let extra_len = usize::from(read_u16_at(archive, offset + 28));
            let name =
                String::from_utf8_lossy(&archive[offset + 30..offset + 30 + name_len]).into_owned();
            let data_offset = offset + 30 + name_len + extra_len;
            if name == wanted_name {
                return data_offset;
            }
            let compressed_len =
                u32::from_le_bytes(archive[offset + 18..offset + 22].try_into().unwrap()) as usize;
            offset = data_offset + compressed_len;
        }
    }

    /// 用 zip crate（独立实现）读一条的内容：给密码走解密，不给密码明读；读尽时自动验 CRC / 认证码
    fn zip_read(
        archive: &mut zip::ZipArchive<File>,
        name: &str,
        password: Option<&[u8]>,
    ) -> zip::result::ZipResult<Vec<u8>> {
        let mut entry = match password {
            Some(password) => archive.by_name_decrypt(name, password)?,
            None => archive.by_name(name)?,
        };
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        Ok(data)
    }

    /// zip crate 读回：名字 → 方法 / 权限 / 内容（带密码的条目要给对密码）
    struct ZipEntryInfo {
        method: CompressionMethod,
        unix_mode: Option<u32>,
        data: Vec<u8>,
    }

    fn read_zip(archive_path: &str, password: &str) -> BTreeMap<String, ZipEntryInfo> {
        let mut archive = zip::ZipArchive::new(File::open(archive_path).unwrap()).unwrap();
        let mut entries = BTreeMap::new();
        for entry_idx in 0..archive.len() {
            let (name, method, unix_mode, data) = {
                let mut entry = if password.is_empty() {
                    archive.by_index(entry_idx).unwrap()
                } else {
                    archive
                        .by_index_decrypt(entry_idx, password.as_bytes())
                        .unwrap_or_else(|_| panic!("密码应当能解出第 {entry_idx} 条"))
                };
                let method = entry.compression();
                let unix_mode = entry.unix_mode();
                let name = entry.name().unwrap().to_string();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                (name, method, unix_mode, data)
            };
            entries.insert(
                name,
                ZipEntryInfo {
                    method,
                    unix_mode,
                    data,
                },
            );
        }
        entries
    }

    /// 目录下的全部文件：相对路径（`/` 分隔）→ 内容
    fn walk_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn visit(dir: &Path, root: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, root, files);
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    files.insert(relative, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        visit(root, root, &mut files);
        files
    }

    /// 自家读侧解回到指定目录：相对路径 → 内容
    fn extract_all(
        archive_path: &str,
        output_dir: &str,
        password: &str,
        table_path: Option<&str>,
    ) -> Result<BTreeMap<String, Vec<u8>>, EngineError> {
        extract(
            &ExtractOptions {
                archive_path: archive_path.to_string(),
                output_dir: output_dir.to_string(),
                force: true,
                jobs: 4,
                password: password.to_string(),
                password_resolver: table_path
                    .map(|table_path| PasswordTable::parse_file(table_path).unwrap()),
                temp_dir: String::new(),
            },
            None,
        )?;
        Ok(walk_files(Path::new(output_dir)))
    }

    /// Store 直通判定：扩展名 + 魔数佐证
    #[test]
    fn store_decisions() {
        assert!(decide_store(b"a.jpg", b"\xff\xd8\xff\xe1trailing"));
        assert!(
            !decide_store(b"a.jpg", "其实是文本".repeat(40).as_bytes()),
            "扩展名改错的文件仍走 Deflate"
        );
        assert!(decide_store(b"A.JPG", b"\xff\xd8\xff"), "扩展名不分大小写");
        assert!(
            !decide_store(b"a.jpg", b"\xff\xd8"),
            "头太短读不到魔数：不赌"
        );
        assert!(decide_store(b"a.mp4", b"\0\0\0\x18ftypisom"));
        assert!(!decide_store(b"a.mp4", b"\0\0\0\x18ftYpisom"));
        assert!(decide_store(b"a.mp3", b"ID3\x04\0"), "mp3 的 ID3 头规则");
        assert!(
            decide_store(b"a.mp3", b"\xff\xe3\x90"),
            "mp3 的帧同步头规则"
        );
        assert!(
            !decide_store(b"a.mp3", b"\xff\x00\x90"),
            "帧同步头按掩码比对：同步位不对不命中"
        );
        assert!(
            decide_store(b"a.dmg", b"whatever"),
            "表里没有魔数规则的信任扩展名"
        );
        assert!(
            !decide_store(b"a.txt", b"\xff\xd8\xff"),
            "不在不可压清单的一律压"
        );
    }

    /// HSA 降档线：满 30MiB 才看比值，比值 ≥99% 才降
    #[test]
    fn hsa_decision_thresholds() {
        let mebibytes = |count: u64| count * MEBIBYTE as u64;
        assert!(
            hsa_downgrade_due(true, (mebibytes(30), mebibytes(30) + 5)),
            "压不动还变大：降"
        );
        // 31.25 MiB = 8000 × 4KiB：恰好 99% 与差一点点
        let four_kib = 4 * 1024u64;
        assert!(
            hsa_downgrade_due(true, (8000 * four_kib, 7920 * four_kib)),
            "比值正好 99%：降"
        );
        assert!(
            !hsa_downgrade_due(true, (8000 * four_kib, 7919 * four_kib)),
            "省下超过 1% = 还值得压"
        );
        assert!(
            !hsa_downgrade_due(true, (mebibytes(30) - 1, mebibytes(30))),
            "没满 30MiB 不看"
        );
        assert!(
            !hsa_downgrade_due(false, (mebibytes(50), mebibytes(50))),
            "首块是 %PDF 的不降档"
        );
    }

    /// 混合目录：方法选择、权限、UTF-8 标记、注释；同输入跨并行度逐字节一致；
    /// zip crate 与自家读侧（test / extract）都能读回
    #[test]
    fn mixed_directory_is_deterministic_and_round_trips() {
        let source = ScratchDir::new("mixed");
        let outputs = ScratchDir::new("mixed-out");
        std::fs::create_dir_all(source.path("proj/sub")).unwrap();
        std::fs::write(source.path("proj/a.txt"), "hello zip 中文".as_bytes()).unwrap();
        std::fs::set_permissions(source.path("proj/a.txt"), Permissions::from_mode(0o600)).unwrap();
        let binary = random_bytes(70_000, 3);
        std::fs::write(source.path("proj/sub/b.bin"), &binary).unwrap();
        std::fs::write(source.path("proj/empty.dat"), b"").unwrap();
        std::fs::write(source.path("proj/名字 中文.txt"), "内容".as_bytes()).unwrap();
        let mut jpeg = b"\xff\xd8\xff\xe0".to_vec();
        jpeg.extend(random_bytes(5_000, 5));
        std::fs::write(source.path("proj/photo.jpg"), &jpeg).unwrap();
        let fake_image = "其实是文本".repeat(400);
        std::fs::write(source.path("proj/fake.jpg"), fake_image.as_bytes()).unwrap();
        let input = source.path("proj");

        let mut reference: Option<Vec<u8>> = None;
        for jobs in [1, 4, 8] {
            let output = outputs.path(&format!("out-{jobs}.zip"));
            let mut opts = options(vec![input.clone()], &output);
            opts.jobs = jobs;
            opts.comment = "归档注释".to_string();
            let stats = run(&opts);
            assert_eq!(stats.file_count, 6);
            assert_eq!(stats.archive, output);
            assert_eq!(
                stats.size_bytes,
                std::fs::metadata(&output).unwrap().len() as i64
            );
            let bytes = std::fs::read(&output).unwrap();
            match &reference {
                None => reference = Some(bytes),
                Some(expected) => assert_eq!(&bytes, expected, "jobs = {jobs}"),
            }
        }
        let archive_path = outputs.path("out-8.zip");
        let bytes = std::fs::read(&archive_path).unwrap();

        let entries = read_zip(&archive_path, "");
        assert_eq!(entries.len(), 6, "不写目录条目");
        assert_eq!(entries["proj/a.txt"].method, CompressionMethod::Deflated);
        assert_eq!(entries["proj/a.txt"].unix_mode, Some(0o100_600));
        assert_eq!(entries["proj/a.txt"].data, "hello zip 中文".as_bytes());
        assert_eq!(
            entries["proj/sub/b.bin"].method,
            CompressionMethod::Deflated
        );
        assert_eq!(entries["proj/sub/b.bin"].data, binary);
        // 空文件也走 Deflate（与 Go 同口径：两个字节的空流）
        assert_eq!(
            entries["proj/empty.dat"].method,
            CompressionMethod::Deflated
        );
        assert!(entries["proj/empty.dat"].data.is_empty());
        assert_eq!(entries["proj/名字 中文.txt"].data, "内容".as_bytes());
        assert_eq!(entries["proj/photo.jpg"].method, CompressionMethod::Stored);
        assert_eq!(entries["proj/photo.jpg"].data, jpeg);
        assert_eq!(
            entries["proj/fake.jpg"].method,
            CompressionMethod::Deflated,
            "魔数对不上不直通"
        );
        assert_eq!(entries["proj/fake.jpg"].data, fake_image.as_bytes());

        // 包内文件名强制 UTF-8（EFS 位）；不用数据描述符
        let central = central_entries(&bytes);
        assert_eq!(central.len(), 6);
        for (name, flags, _) in &central {
            assert_ne!(flags & FLAG_UTF8, 0, "{name}: EFS 位没有置上");
            assert_eq!(flags & FLAG_DATA_DESCRIPTOR, 0, "{name}: 不该带数据描述符");
        }
        let archive = zip::ZipArchive::new(File::open(&archive_path).unwrap()).unwrap();
        assert_eq!(archive.comment(), "归档注释".as_bytes());

        // 自家读侧：test 逐条校验通过，extract 解回逐字节一致
        let report = test_archive(&archive_path, "").unwrap();
        assert_eq!(report.tested_entries, 6);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        let restored = extract_all(&archive_path, &outputs.path("restored"), "", None).unwrap();
        let mut expected = BTreeMap::new();
        expected.insert(
            "proj/a.txt".to_string(),
            "hello zip 中文".as_bytes().to_vec(),
        );
        expected.insert("proj/sub/b.bin".to_string(), binary);
        expected.insert("proj/empty.dat".to_string(), Vec::new());
        expected.insert("proj/名字 中文.txt".to_string(), "内容".as_bytes().to_vec());
        expected.insert("proj/photo.jpg".to_string(), jpeg);
        expected.insert("proj/fake.jpg".to_string(), fake_image.into_bytes());
        assert_eq!(restored, expected);
    }

    /// `--level 0`：全部 Store，一字节不压（超过缓冲上限的大文件走顺序流式，也是原样）
    #[test]
    fn level_zero_stores_everything() {
        let source = ScratchDir::new("level0");
        std::fs::write(source.path("a.txt"), text_bytes(50_000)).unwrap();
        std::fs::write(source.path("b.bin"), random_bytes(400_000, 7)).unwrap();
        let output = source.path("out.zip");
        let mut opts = options(vec![source.path("a.txt"), source.path("b.bin")], &output);
        opts.level = 0;
        let stats = run(&opts);
        assert_eq!(stats.file_count, 2);
        // 每条 = 局部头 30 + 名字 5 + 时间戳 9 + 数据；中央目录每条 46 + 5 + 9；EOCD 22
        let expected_len = (30 + 5 + 9) * 2 + 50_000 + 400_000 + (46 + 5 + 9) * 2 + EOCD_BYTES;
        assert_eq!(stats.size_bytes, expected_len as i64);
        let entries = read_zip(&output, "");
        assert_eq!(entries["a.txt"].method, CompressionMethod::Stored);
        assert_eq!(entries["b.bin"].method, CompressionMethod::Stored);
        assert_eq!(entries["b.bin"].data.len(), 400_000);
    }

    /// 大文本走分块并行：块间同步刷新的缝合标记、跨线程数逐字节一致、解回无损
    #[test]
    fn big_text_is_chunked_with_sync_seams() {
        let source = ScratchDir::new("chunks");
        let text = text_bytes(4 * MEBIBYTE + 777);
        std::fs::write(source.path("big.txt"), &text).unwrap();
        let mut reference: Option<Vec<u8>> = None;
        for jobs in [1, 6] {
            let output = source.path(&format!("out-{jobs}.zip"));
            let mut opts = options(vec![source.path("big.txt")], &output);
            opts.jobs = jobs;
            run(&opts);
            let bytes = std::fs::read(&output).unwrap();
            match &reference {
                None => reference = Some(bytes),
                Some(expected) => assert_eq!(&bytes, expected, "jobs = {jobs}"),
            }
        }
        let archive = reference.unwrap();
        // 4 MiB + 777 = 33 块，前 32 块是非末块：每道块间接缝一个同步刷新标记（空存储块）
        let seam_count = archive
            .windows(4)
            .filter(|window| *window == [0, 0, 0xff, 0xff])
            .count();
        assert!(seam_count >= 32, "同步刷新标记只有 {seam_count} 个");
        assert!(
            archive.len() < text.len() / 20,
            "高度可压的文本应当压得很小: {}",
            archive.len()
        );
        assert_eq!(
            read_zip(&source.path("out-1.zip"), "")["big.txt"].data,
            text
        );
    }

    /// 跨块字典衔接：块边界落进重复段落里，后面的块回引前块尾部（比值接近单流）
    #[test]
    fn dictionary_linkage_keeps_ratio() {
        let source = ScratchDir::new("dict");
        let mut data = random_bytes(98_304, 21);
        let tail = text_bytes(32_000);
        for _ in 0..48 {
            data.extend_from_slice(&tail);
        }
        std::fs::write(source.path("linkage.bin"), &data).unwrap();
        let output = source.path("out.zip");
        let stats = run(&options(vec![source.path("linkage.bin")], &output));
        assert!(
            stats.size_bytes < 350_000,
            "字典衔接失效: {}",
            stats.size_bytes
        );
        assert_eq!(read_zip(&output, "")["linkage.bin"].data, data);
    }

    /// HSA 运行时降档：不可压的前缀满 30MiB 后，后面跟着的可压内容也降成 Store 原样入包。
    /// 降档点只看内容——与线程数无关，产出逐字节一致
    #[test]
    fn incompressible_prefix_downgrades_to_store() {
        let source = ScratchDir::new("hsa");
        // 前缀 247 块：第 247 块（第一块文本）决策时，前 239 块写完后的累计已到 240 块
        // （正好 30 MiB）且比值过线 → 从这一块起降 level 0
        let prefix_len = 247 * DEFLATE_CHUNK_BYTES;
        let mut data = random_bytes(prefix_len, 31);
        let text_len = MEBIBYTE / 2;
        data.extend(text_bytes(text_len));
        std::fs::write(source.path("mixed.bin"), &data).unwrap();
        let mut reference: Option<Vec<u8>> = None;
        for jobs in [1, 8] {
            let output = source.path(&format!("out-{jobs}.zip"));
            let mut opts = options(vec![source.path("mixed.bin")], &output);
            opts.jobs = jobs;
            run(&opts);
            let bytes = std::fs::read(&output).unwrap();
            match &reference {
                None => reference = Some(bytes),
                Some(expected) => assert_eq!(&bytes, expected, "降档点与线程数无关"),
            }
        }
        let archive = reference.unwrap();
        // 降档没发生的话，跟着的半 MiB 文本会被压到几十 KB；发生了就原样入包
        assert!(
            archive.len() > prefix_len + text_len - 64 * 1024,
            "降档没有发生: {}",
            archive.len()
        );
        assert!(
            archive.len() < prefix_len + text_len + 64 * 1024,
            "随机前缀不该被压大: {}",
            archive.len()
        );
        let restored = extract_all(
            &source.path("out-8.zip"),
            &source.path("restored"),
            "",
            None,
        )
        .unwrap();
        assert_eq!(restored["mixed.bin"], data);
    }

    /// 加密：整条目 / 分块并行 / 顺序流式三条写入路径都在路上加密；
    /// 无密码、错密码、篡改密文各有去处
    #[test]
    fn encryption_covers_every_write_path() {
        let source = ScratchDir::new("aes");
        std::fs::create_dir_all(source.path("data")).unwrap();
        std::fs::write(source.path("data/small.txt"), "秘密内容".repeat(50)).unwrap();
        // 超过缓冲上限：分块并行，路上加密
        let mut big = random_bytes(300_000, 41);
        big.extend(text_bytes(200_000));
        std::fs::write(source.path("data/big.bin"), &big).unwrap();
        let output = source.path("out.zip");
        let mut opts = options(vec![source.path("data")], &output);
        opts.password = "pw 秘密".to_string();
        let stats = run(&opts);
        assert_eq!(stats.file_count, 2);

        // 压缩法是 99（AES），标志位带加密位
        let bytes = std::fs::read(&output).unwrap();
        let central = central_entries(&bytes);
        assert_eq!(central.len(), 2);
        for (name, flags, method) in &central {
            assert_eq!(*method, METHOD_AES, "{name}");
            assert_ne!(flags & FLAG_ENCRYPTED, 0, "{name}: 加密位没有置上");
        }
        let entries = read_zip(&output, "pw 秘密");
        assert_eq!(
            entries["data/small.txt"].data,
            "秘密内容".repeat(50).as_bytes()
        );
        assert_eq!(entries["data/big.bin"].data, big);
        // zip crate 对加密条目报内层压缩法
        assert_eq!(entries["data/big.bin"].method, CompressionMethod::Deflated);

        // 不给密码：zip crate 拒绝，自家读侧明说需要密码
        assert!(
            zip::ZipArchive::new(File::open(&output).unwrap())
                .unwrap()
                .by_index(0)
                .is_err()
        );
        let missing = extract_all(&output, &source.path("no-pw"), "", None).unwrap_err();
        assert!(missing.to_string().contains("需要 --password"), "{missing}");
        // 错密码
        let wrong = extract_all(&output, &source.path("wrong-pw"), "错的", None).unwrap_err();
        assert!(wrong.to_string().contains(WRONG_PASSWORD_TEXT), "{wrong}");
        // 带对密码：自家读侧解回
        let restored = extract_all(&output, &source.path("restored"), "pw 秘密", None).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored["data/big.bin"], big);

        // 篡改密文的一个字节（盐 16 + 密码校验值 2 之后）：认证码不过
        let mut tampered = bytes.clone();
        let data_offset = local_data_offset(&tampered, "data/big.bin");
        tampered[data_offset + 25] ^= 0x01;
        let tampered_path = source.path("tampered.zip");
        std::fs::write(&tampered_path, &tampered).unwrap();
        let failure = extract_all(
            &tampered_path,
            &source.path("tampered-out"),
            "pw 秘密",
            None,
        )
        .unwrap_err();
        assert!(
            failure.to_string().contains(WRONG_PASSWORD_TEXT),
            "{failure}"
        );

        // level 0 + 密码：不可压的大文件走顺序流式 Store，照样加密
        let blob = random_bytes(300_000, 42);
        std::fs::write(source.path("data/blob.bin"), &blob).unwrap();
        let store_output = source.path("store.zip");
        let mut store_opts = options(vec![source.path("data/blob.bin")], &store_output);
        store_opts.level = 0;
        store_opts.password = "pw".to_string();
        run(&store_opts);
        let store_entries = read_zip(&store_output, "pw");
        assert_eq!(store_entries["blob.bin"].data, blob);
        assert_eq!(store_entries["blob.bin"].method, CompressionMethod::Stored);
    }

    /// 密码表逐文件生效：命中的用它，没命中的回退整档密码（这里没给 = 明文）
    #[test]
    fn password_table_is_per_entry() {
        let source = ScratchDir::new("table");
        std::fs::create_dir_all(source.path("data")).unwrap();
        std::fs::write(source.path("data/a.txt"), "aaa".repeat(100)).unwrap();
        std::fs::write(source.path("data/b.txt"), "bbb".repeat(100)).unwrap();
        std::fs::write(source.path("data/c.txt"), "ccc".repeat(100)).unwrap();
        let table_path = source.path("table.txt");
        std::fs::write(&table_path, "# 注释\na.txt=one\nb.txt=two\n").unwrap();
        let output = source.path("out.zip");
        let mut opts = options(vec![source.path("data")], &output);
        opts.password_resolver = Some(PasswordTable::parse_file(&table_path).unwrap());
        run(&opts);

        let mut archive = zip::ZipArchive::new(File::open(&output).unwrap()).unwrap();
        assert_eq!(
            zip_read(&mut archive, "data/a.txt", Some(b"one")).unwrap(),
            "aaa".repeat(100).as_bytes()
        );
        assert!(
            zip_read(&mut archive, "data/a.txt", Some(b"two")).is_err(),
            "a.txt 不认 b 的密码"
        );
        assert!(
            zip_read(&mut archive, "data/a.txt", None).is_err(),
            "a.txt 不是明文"
        );
        assert_eq!(
            zip_read(&mut archive, "data/b.txt", Some(b"two")).unwrap(),
            "bbb".repeat(100).as_bytes()
        );
        // 没命中、也没给整档密码：明文
        assert_eq!(
            zip_read(&mut archive, "data/c.txt", None).unwrap(),
            "ccc".repeat(100).as_bytes()
        );
        // 自家读侧配同一张表解回
        let restored =
            extract_all(&output, &source.path("restored"), "", Some(&table_path)).unwrap();
        assert_eq!(restored.len(), 3);
        assert_eq!(restored["data/b.txt"], "bbb".repeat(100).as_bytes());
    }

    /// 符号链接解引用进包；目标不存在 / 指向目录 / 非常规文件 / 非 UTF-8 文件名点名报错，不留半成品
    #[test]
    fn symlinks_are_dereferenced_or_rejected() {
        let source = ScratchDir::new("links");
        std::fs::create_dir_all(source.path("data/sub")).unwrap();
        std::fs::write(source.path("data/real.txt"), "真身".as_bytes()).unwrap();
        std::fs::set_permissions(source.path("data/real.txt"), Permissions::from_mode(0o640))
            .unwrap();
        std::os::unix::fs::symlink("real.txt", source.path("data/link.txt")).unwrap();
        let ok_output = source.path("ok.zip");
        run(&options(vec![source.path("data")], &ok_output));
        let entries = read_zip(&ok_output, "");
        assert_eq!(entries["data/link.txt"].data, "真身".as_bytes());
        // 权限位记目标的（链接自身是 755：按它落盘就是一个可执行文件）
        assert_eq!(entries["data/link.txt"].unix_mode, Some(0o100_640));

        // 目标不存在
        std::os::unix::fs::symlink("nowhere.txt", source.path("data/dangling.txt")).unwrap();
        let bad_output = source.path("bad.zip");
        let failure = run_err(&options(vec![source.path("data")], &bad_output));
        assert!(
            failure.starts_with("符号链接的目标不存在，无法打包进 zip: ")
                && failure.ends_with(" -> nowhere.txt"),
            "{failure}"
        );
        assert!(!Path::new(&bad_output).exists(), "必错的输入不留半成品");

        // 指向目录
        std::fs::remove_file(source.path("data/dangling.txt")).unwrap();
        std::os::unix::fs::symlink("sub", source.path("data/dirlink")).unwrap();
        let failure = run_err(&options(vec![source.path("data")], &bad_output));
        assert!(
            failure.starts_with("符号链接指向目录，无法打包进 zip: ")
                && failure.ends_with(" -> sub"),
            "{failure}"
        );
        std::fs::remove_file(source.path("data/dirlink")).unwrap();

        // 非常规文件（收集期打的标记）：动工前拦下
        let opts = options(vec![source.path("data")], &bad_output);
        let mut tasks = collect_for_compress(&opts, None).unwrap();
        tasks.push(CompressTask {
            source_path: source.path("data/pipe").into(),
            entry_name: "data/pipe".into(),
            size: 0,
            perm: 0o644,
            modified: std::time::SystemTime::UNIX_EPOCH,
            is_symlink: false,
            is_irregular: true,
        });
        let failure = compress_zip(&opts, &tasks, None).unwrap_err().to_string();
        assert!(failure.starts_with("非常规文件，无法打包: "), "{failure}");

        // 非 UTF-8 文件名（macOS 的文件系统不许建这种名字，直接给任务）
        let bad_name_task = CompressTask {
            source_path: source.path("data/real.txt").into(),
            entry_name: GoStr::from_bytes(b"data/\xff.txt".to_vec()),
            size: 3,
            perm: 0o644,
            modified: std::time::SystemTime::UNIX_EPOCH,
            is_symlink: false,
            is_irregular: false,
        };
        let failure = plan_entry(&opts, &bad_name_task).unwrap_err().to_string();
        assert!(
            failure.starts_with("写入文件失败") && failure.contains("UTF-8"),
            "{failure}"
        );
    }

    /// 收集之后文件变大：整条目路径改走流式 deflate（密码照加），解回的是变大后的全文
    #[test]
    fn grown_file_falls_back_to_streaming() {
        let source = ScratchDir::new("grew");
        let grown = text_bytes(3 * MEBIBYTE);
        for (label, password) in [("plain", ""), ("aes", "pw")] {
            std::fs::write(source.path("small.txt"), "small").unwrap();
            let output = source.path(&format!("out-{label}.zip"));
            let mut opts = options(vec![source.path("small.txt")], &output);
            opts.password = password.to_string();
            let tasks = collect_for_compress(&opts, None).unwrap();
            let entries = plan_entries(&opts, &tasks).unwrap();
            assert_eq!(entries[0].plan, EntryPlan::Buffered, "收集时还是小文件");
            // 规划之后、压缩之前被改动
            std::fs::write(source.path("small.txt"), &grown).unwrap();
            compress_planned(&opts, entries, None).unwrap();
            assert_eq!(read_zip(&output, password)["small.txt"].data, grown);
        }
    }

    /// 统一入口：注释超长在动工前报错；tar 分卷首尾相接还是一份完整归档
    #[test]
    fn comment_limit_and_volume_split_end_to_end() {
        let source = ScratchDir::new("e2e");
        std::fs::write(source.path("a.txt"), text_bytes(1000)).unwrap();
        let output = source.path("out.zip");
        let mut opts = options(vec![source.path("a.txt")], &output);
        opts.comment = "x".repeat(MAX_COMMENT_BYTES + 1);
        let failure = compress(&opts, None).unwrap_err();
        assert_eq!(
            failure.to_string(),
            "归档注释过长: 65536 字节（上限 65535）"
        );
        assert!(!Path::new(&output).exists());

        let random = random_bytes(300_000, 77);
        std::fs::write(source.path("blob.bin"), &random).unwrap();
        let tar_output = source.path("out.tar");
        let mut tar_opts = options(vec![source.path("blob.bin")], &tar_output);
        tar_opts.volume_size = 2 * 65_536;
        let stats = compress(&tar_opts, None).unwrap();
        assert_eq!(stats.archive, format!("{tar_output}.001"), "分卷后报首卷");
        assert!(!Path::new(&tar_output).exists(), "整档切完删原件");
        // 512 头 + 300032 数据 + 1024 尾 = 301568 字节 → 两卷整的 + 一卷零头
        assert_eq!(stats.size_bytes, 512 + 300_032 + 1024);
        let volume_sizes: Vec<u64> = ["001", "002", "003"]
            .iter()
            .map(|suffix| {
                std::fs::metadata(format!("{tar_output}.{suffix}"))
                    .unwrap()
                    .len()
            })
            .collect();
        assert_eq!(volume_sizes, [131_072, 131_072, 39_424]);
        let mut joined = Vec::new();
        for suffix in ["001", "002", "003"] {
            joined.extend_from_slice(&std::fs::read(format!("{tar_output}.{suffix}")).unwrap());
        }
        // 拼回来是 tar crate 读得懂的完整归档
        let mut tar_archive = tar::Archive::new(joined.as_slice());
        let mut entry = tar_archive.entries().unwrap().next().unwrap().unwrap();
        let mut restored = Vec::new();
        entry.read_to_end(&mut restored).unwrap();
        assert_eq!(entry.path().unwrap(), Path::new("blob.bin"));
        assert_eq!(restored, random);
    }
}
