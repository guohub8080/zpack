//! zip 写入管线：条目级并行 + 大单文件 128KB 分块并行（字典衔接）+ 魔数 Store 直通 +
//! HSA 运行时降档 + WinZip AES 加密。`core/zip.go` 的 `zipWriteArchive` 的移植——
//! 算法参数与决策纪律照搬（同输入产出确定的归档），编排重写：
//!
//! - 单线程调度 + 工作线程池：主线程按任务顺序派单、按同一顺序写盘。工作线程从一条有界
//!   共享队列抢单（空闲即接活，没有轮转派单的队头阻塞）；HSA 的降档决策输入照样钉死为
//!   本组「前 k−W 块的累计比值」，与线程时序、线程数都无关；
//! - 分块条目的源文件只打开一次：主线程顺序读出 128KB 块，在内存里滑动保留上一块尾部
//!   32KB 作预置字典，把（块数据 + 字典）一并派给工作线程（在飞窗口有界，驻留内存数 MB）；
//!   工作线程各持一个分块压缩器，底层压缩器每块新建——zlib-rs 的 `reset()` 不清滑窗，复用的实例
//!   压同一块会随线程历史变出另一种等长编码，逐字节一致就守不住；
//! - 分块产物直接写进归档、写完回填 CRC 与尺寸——不拼临时文件（Go 每个大条目落一次盘），
//!   `--temp-dir` 对 zip 不再有用；
//! - 压不动的小条目自动回退 Store（压完不比原样小的就不压——7-Zip / Bandizip 同口径）；
//! - 压缩档 7-9 的整条目小文件走 libdeflate 高压编码器（[`super::highratio`]，比 zlib 同档位再小
//!   几个百分点）；大文件分块要靠 32KB 字典衔接，仍是 zlib-rs；
//! - 加密大条目也走分块并行（Go 是单线程 deflate 落临时文件再加密）；
//! - 符号链接的目标不存在 / 指向目录、非常规文件：动工前点名报错（Go 是一句 open 失败，
//!   或卡死在管道文件上）。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::SystemTime;

use super::cancel::{self, CancelAwareReader};
use super::collect::{CompressTask, perm_bits};
use super::common::ProgressReporter;
use super::deflate::{
    CHUNK_DICT_BYTES, ChunkDeflater, CombinedCrc, DEFLATE_CHUNK_BYTES, DeflateLevel, chunk_crc,
};
use super::highratio::SmallEntryDeflater;
use super::tarwrite::{
    create_output_file, entry_failure, invalid_name_error, open_source, output_size, read_failure,
};
use super::workqueue::{BufferPool, WorkQueue, WorkerQueue};
use super::zipaes::{AES_SALT_LEN, AesEncoder};
use super::zipstore::{EntryMeta, EntrySlot, METHOD_DEFLATE, METHOD_STORE, ZipStore};
use super::{CompressOptions, CompressStats, EngineError, Logger};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 单条目内存缓冲上限 = 分块并行管线触发阈值：超过它的大文件走 128KB 分块并行
/// （业界主流压缩器的 0x40001——256KB+1 即切多线程 deflate）
pub const ENTRY_BUFFER_CAP_BYTES: u64 = 0x40001;

/// 压缩并行度上限：对齐 `--jobs 1..=64` 的契约范围。在飞单子的内存预算随线程数线性涨
/// （64 线程时分块条目在飞约 66 × 160KB ≈ 10MB），换来 16~64 线程的桌面 CPU 跑满
pub const COMPRESS_MAX_WORKERS: usize = 64;

/// HSA 降档决策的滞后块数（定值，不随 `--jobs` 变、也不随并行上限变）：第 k 块看
/// 「前 k−8 块」写完后的累计比值。Go 那边滞后量 = 当时的窗口长度，换并行度产出会变；
/// 这里钉死成常量——同输入跨 `--jobs` 逐字节一致
const HSA_DECISION_LAG: usize = 8;

/// HSA 运行时降档检查点：累计未压缩满 30MiB（0x1e00000，业界主流生产者循环值）后开始检查比值
const HSA_MIN_UNCOMP_BYTES: u64 = 0x1e00000;

/// HSA 运行时降档阈值（Bandizip v7.40 口径：98.5% = 985 / 1000，不可压实证 → 剩余块降 level 0）
const HSA_RATIO_NUMERATOR: u64 = 985;
const HSA_RATIO_DENOMINATOR: u64 = 1000;

/// 低于此字节数的极小条目（含 0 字节空文件）直接落 Store：raw deflate 最小开销下绝无压缩收益
/// （Bandizip v7.40 同口径 `<= 5B` 强制 Store）
const MIN_DEFLATE_ENTRY_BYTES: usize = 5;

/// 单块经 `ChunkDeflater` 块级 stored 回退后相对原长的最大增量保守上界（128KB 块最多 3 个
/// 5 字节 stored 头 + 5 字节 sync 缝合点 = 20 字节；留足余量取 64 字节用于安全提前放行判断）
const HSA_MAX_CHUNK_EXPANSION_BYTES: u128 = 64;

/// 魔数佐证需要读到的文件头长度（最长魔数 16 字节：ASF/WMV/WMA 容器头 GUID）
const ENTRY_HEADER_SNIFF_LEN: usize = 16;

/// 归档输出文件的写缓冲（256 KiB）：配合小条目零 seek 顺序写大幅降低系统调用次数
const ZIP_OUTPUT_BUFFER_BYTES: usize = 256 << 10;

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

/// 源文件在压缩期间变短的报错文案
const SHRUNK_SOURCE_TEXT: &str = "源文件在压缩期间被改动（变短了）";

/// 已压缩格式的扩展名（High Speed Archiving）：重压无收益，Store 直通
const INCOMPRESSIBLE_EXTENSIONS: &[&str] = &[
    // 图片
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".heic", ".heif", ".avif", ".jxl",
    // 音视频（均配魔数佐证；`.wav` 未压缩 PCM、`.ram` 纯文本清单均不纳入）
    ".mp4", ".m4v", ".m4b", ".f4v", ".3gp", ".3g2", ".mov", ".mkv", ".webm", ".avi", ".flv",
    ".rm", ".rmvb", ".asf", ".wmv", ".wma", ".swf", ".mp3", ".m4a", ".aac", ".flac", ".ogg",
    ".opus", ".ape", ".wv",
    // 已压缩的归档与单流压缩
    ".zip", ".gz", ".bz2", ".xz", ".zst", ".lz4", ".7z", ".rar", ".cab", ".wim", ".esd",
    // 文档、程序包与镜像（`.pdf` 走 Deflate 并由 `PDF_MAGIC` 豁免运行时 HSA 降档，
    // `.iso` 为未压缩光盘扇区镜像，二者均不放进静态 Store 直通表）
    ".docx", ".xlsx", ".pptx", ".apk", ".ipa", ".epub", ".whl", ".jar", ".dmg",
    // 字体
    ".woff", ".woff2",
];

/// 单条魔数佐证规则：`offset` 处按 `mask` 比对 `prefix`（掩码为空 = 逐字节精确比对）
struct MagicSniff {
    extensions: &'static [&'static str],
    offset: usize,
    prefix: &'static [u8],
    mask: &'static [u8],
}

/// 魔数佐证表：扩展名命中不可压清单后再读文件头比对，对不上仍走 Deflate
/// （防改错扩展名的文件被 Store 放大）。同扩展名可以有多条规则（任一命中即过）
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
    // EBML 头：Matroska 与 WebM 同源
    MagicSniff {
        extensions: &[".mkv", ".webm"],
        offset: 0,
        prefix: b"\x1aE\xdf\xa3",
        mask: b"",
    },
    // ISO BMFF：`ftyp` 盒在偏移 4（品牌随格式而异，不比对）
    MagicSniff {
        extensions: &[
            ".mp4", ".m4v", ".m4b", ".f4v", ".3gp", ".3g2", ".mov", ".m4a", ".heic", ".heif",
            ".avif",
        ],
        offset: 4,
        prefix: b"ftyp",
        mask: b"",
    },
    // Flash Video（FLV v1）
    MagicSniff {
        extensions: &[".flv"],
        offset: 0,
        prefix: b"FLV\x01",
        mask: b"",
    },
    // 压缩态 SWF（CWS=zlib / ZWS=LZMA）；未压缩的 FWS 不命中，自然走 Deflate
    MagicSniff {
        extensions: &[".swf"],
        offset: 0,
        prefix: b"CWS",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".swf"],
        offset: 0,
        prefix: b"ZWS",
        mask: b"",
    },
    // RealMedia 容器（RM / RMVB）
    MagicSniff {
        extensions: &[".rm", ".rmvb"],
        offset: 0,
        prefix: b".RMF",
        mask: b"",
    },
    // ASF / WMV / WMA：16 字节 ASF_Header_Object GUID（75B22630-668E-11CF-A6D9-00AA0062CE6C）
    MagicSniff {
        extensions: &[".asf", ".wmv", ".wma"],
        offset: 0,
        prefix: b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c",
        mask: b"",
    },
    // Monkey's Audio（APE）与 WavPack（WV）无损压缩音频
    MagicSniff {
        extensions: &[".ape"],
        offset: 0,
        prefix: b"MAC ",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".wv"],
        offset: 0,
        prefix: b"wvpk",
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
        extensions: &[".ogg", ".opus"],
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
    // ZIP 容器：Office 文档、安卓 / iOS 应用、电子书、Python 轮子都是它的派生格式
    MagicSniff {
        extensions: &[
            ".zip", ".jar", ".docx", ".xlsx", ".pptx", ".apk", ".ipa", ".epub", ".whl",
        ],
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
        extensions: &[".lz4"],
        offset: 0,
        prefix: b"\x04\x22\x4d\x18",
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
        extensions: &[".cab"],
        offset: 0,
        prefix: b"MSCF",
        mask: b"",
    },
    // WIM：`MSWIM` 是常规镜像，`WLPWM` 是以 LZX / XPRESS 压缩过的 ESD 镜像
    MagicSniff {
        extensions: &[".wim", ".esd"],
        offset: 0,
        prefix: b"MSWIM\0\0\0",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".wim", ".esd"],
        offset: 0,
        prefix: b"WLPWM\0\0\0",
        mask: b"",
    },
    // JPEG XL：裸码流，或带 12 字节容器头的封装
    MagicSniff {
        extensions: &[".jxl"],
        offset: 0,
        prefix: b"\xff\x0a",
        mask: b"",
    },
    MagicSniff {
        extensions: &[".jxl"],
        offset: 0,
        prefix: b"\x00\x00\x00\x0cJXL ",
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
    /// 本条目 WinZip AES 的盐：规划时按任务顺序一次取定——与并行度、线程时序都无关
    aes_salt: [u8; AES_SALT_LEN],
    /// 首块不是 `%PDF`：才有 HSA 运行时降档的资格
    hsa_eligible: bool,
}

#[cfg(test)]
thread_local! {
    /// 测试用：定种子的随机源（跨并行度逐字节比对归档要盐确定）；None = 系统 CSPRNG
    static SEEDED_RNG_SEED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// 归档写入的随机源（WinZip AES 的盐）：系统的线程本地 CSPRNG
fn archive_rng() -> Box<dyn rand::Rng> {
    #[cfg(test)]
    if let Some(seed) = SEEDED_RNG_SEED.get() {
        use rand::SeedableRng as _;
        return Box::new(rand::rngs::StdRng::seed_from_u64(seed));
    }
    Box::new(rand::rng())
}

/// 在定种子的随机源下跑一段（仅测试）：同一份输入每次取到同样的盐 → 同样的归档字节
#[cfg(test)]
fn with_seeded_rng<T>(seed: u64, action: impl FnOnce() -> T) -> T {
    SEEDED_RNG_SEED.with(|seed_slot| {
        let previous = seed_slot.replace(Some(seed));
        let outcome = action();
        seed_slot.set(previous);
        outcome
    })
}

/// 全量规划（含符号链接解析与大文件的魔数预读）；必错的输入在这里就拦下
fn plan_entries(
    options: &CompressOptions,
    tasks: &[CompressTask],
) -> Result<Vec<PlannedEntry>, EngineError> {
    let mut rng = archive_rng();
    tasks
        .iter()
        .map(|task| plan_entry(options, task, rng.as_mut()))
        .collect()
}

fn plan_entry(
    options: &CompressOptions,
    task: &CompressTask,
    rng: &mut dyn rand::Rng,
) -> Result<PlannedEntry, EngineError> {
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
        if !target_metadata.is_file() {
            return Err(EngineError::Message(format!(
                "符号链接指向非常规文件，无法打包进 zip: {} -> {}",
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
    // 只有超过缓冲上限的大文件才需要预读文件头（定 Streamed / Chunked 与 HSA 资格）；
    // 小条目整条目进内存后魔数判定在压缩时做，不为读 16 个字节多开一次文件
    let header = if size > ENTRY_BUFFER_CAP_BYTES {
        read_header(source_path)?
    } else {
        Vec::new()
    };
    let plan = if size <= ENTRY_BUFFER_CAP_BYTES {
        EntryPlan::Buffered
    } else if options.level == 0 || decide_store(entry_name, &header) {
        EntryPlan::Streamed
    } else {
        EntryPlan::Chunked
    };
    let mut aes_salt = [0u8; AES_SALT_LEN];
    rng.fill_bytes(&mut aes_salt);
    Ok(PlannedEntry {
        task: task.clone(),
        size,
        perm,
        modified,
        plan,
        password: resolve_entry_password(options, entry_name),
        aes_salt,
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
        salt: [u8; AES_SALT_LEN],
    },
    /// 大文件的一个分片：主线程已经把块数据与前一块尾部的字典读好
    Chunk {
        chunk_data: Vec<u8>,
        dictionary: Vec<u8>,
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

    /// 写完一块：累计值推进
    fn push_written(&mut self, raw_len: u64, compressed_len: u64) {
        let (uncompressed, compressed) = self.snapshots.last().copied().unwrap_or((0, 0));
        self.snapshots
            .push((uncompressed + raw_len, compressed + compressed_len));
    }
}

/// 分块条目的顺序读取端：源文件只打开一次，128KB 块顺序读出；每读完一块，把它的尾部
/// ≤32KB 留作下一块的预置字典（不再为字典回退 seek 重读）
struct ChunkReader {
    /// 正在读的分块条目下标
    task_idx: usize,
    source_file: File,
    /// 上一块的尾部（下一块的字典；首块之前是空的）
    tail: Vec<u8>,
    source_path: PathBuf,
}

impl ChunkReader {
    /// 顺序读满一块。读不满 = 源文件在压缩期间变短了（报错不硬拼，CRC / 尺寸才不会错）
    fn read_exact(&mut self, buffer: &mut [u8]) -> Result<(), EngineError> {
        let mut reader = CancelAwareReader::new(&mut self.source_file);
        let mut filled = 0usize;
        while filled < buffer.len() {
            match reader.read(&mut buffer[filled..]) {
                Ok(0) => {
                    return Err(EngineError::Message(format!(
                        "{SHRUNK_SOURCE_TEXT}: {}",
                        self.source_path.to_string_lossy()
                    )));
                }
                Ok(count) => filled += count,
                Err(io_err) => return Err(entry_failure(read_failure(&self.source_path, io_err))),
            }
        }
        Ok(())
    }
}

/// 测试用：分块读取端打开过的源文件路径（每个分块条目只该出现一次——只打开一次）
#[cfg(test)]
static CHUNK_READER_OPENED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// 单线程调度器：按任务顺序派单、按同一顺序写盘
struct Orchestrator {
    /// 有界共享任务队列：空闲线程先到先得，没有轮转派单的队头阻塞
    jobs: WorkQueue<WorkUnit>,
    results: mpsc::Receiver<(u64, UnitResult)>,
    /// 乱序到达的结果（按单号排）
    pending: BTreeMap<u64, UnitResult>,
    /// 分块缓冲的回收池（与工作线程共享）
    pool: Arc<BufferPool>,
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
    /// 当前分块条目的读取端（派到分块条目时打开，最后一块派出去就关）
    chunk_reader: Option<ChunkReader>,
}

/// 工作线程的常驻家当：按档位持有的分块压缩器 + 可复用整条目小文件压缩器 + 分块缓冲回收池
struct WorkerContext {
    /// 常规档的分块压缩器（大文件 128KB 分块）
    normal: Option<ChunkDeflater>,
    /// HSA 降档后的 level 0 压缩器（纯 Rust RFC 1951 stored 块直写，零分配重建）
    stored: Option<ChunkDeflater>,
    /// 全档位（level 1-9）的整条目小文件压缩器（libdeflate，线程常驻复用 + 复用草稿缓冲）
    small_entry: Option<SmallEntryDeflater>,
    pool: Arc<BufferPool>,
}

impl WorkerContext {
    fn new(pool: Arc<BufferPool>) -> Self {
        WorkerContext {
            normal: None,
            stored: None,
            small_entry: None,
            pool,
        }
    }

    /// 本线程上压缩档为 `level` 的分块压缩器
    fn deflater_for(&mut self, level: DeflateLevel) -> &mut ChunkDeflater {
        if level == 0 {
            self.stored.get_or_insert_with(|| ChunkDeflater::new(0))
        } else if self
            .normal
            .as_ref()
            .is_none_or(|deflater| deflater.level() != level)
        {
            self.normal.insert(ChunkDeflater::new(level))
        } else {
            self.normal.as_mut().expect("上面判过：常规档压缩器已在")
        }
    }

    /// 本线程上压缩档为 `level` 的整条目小文件压缩器（档位换了才重建）
    fn small_entry_for(&mut self, level: DeflateLevel) -> &mut SmallEntryDeflater {
        if self
            .small_entry
            .as_ref()
            .is_none_or(|deflater| deflater.level() != level)
        {
            self.small_entry = Some(SmallEntryDeflater::new(level));
        }
        self.small_entry
            .as_mut()
            .expect("上面判过：小条目压缩器已在")
    }

    /// 干一个单子
    fn run_unit(&mut self, unit: WorkUnit) -> UnitResult {
        if cancel::is_cancel_requested() {
            return Err(EngineError::Cancelled);
        }
        match unit.kind {
            UnitKind::Buffered {
                task,
                level,
                password,
                salt,
            } => self.compress_buffered(&task, level, password.as_deref(), salt),
            UnitKind::Chunk {
                chunk_data,
                dictionary,
                is_last,
                level,
            } => {
                let outcome = self
                    .deflater_for(level)
                    .compress(&chunk_data, is_last, &dictionary)
                    .map(|compressed| UnitOutput::Chunk {
                        compressed,
                        crc: chunk_crc(&chunk_data),
                        raw_len: chunk_data.len(),
                    })
                    .map_err(deflate_failure);
                self.pool.give(chunk_data);
                self.pool.give(dictionary);
                outcome
            }
        }
    }

    /// 整条目压缩：读魔数定 Store / Deflate，产出可直接入包的字节（带密码的在这里就加密）。
    /// 只读「缓冲上限 + 1」字节，读到上限之外就交 `Grew`（主线程改走流式）。
    /// 极小条目（含空文件，`<= 5B`）与压不动的数据直接落 Store（与 Bandizip / 7-Zip 同口径）
    fn compress_buffered(
        &mut self,
        task: &CompressTask,
        level: DeflateLevel,
        password: Option<&str>,
        salt: [u8; AES_SALT_LEN],
    ) -> UnitResult {
        let source_path = Path::new(&task.source_path);
        let raw = read_up_to(source_path, ENTRY_BUFFER_CAP_BYTES + 1)?;
        if raw.len() as u64 > ENTRY_BUFFER_CAP_BYTES {
            return Ok(UnitOutput::Grew);
        }
        let uncompressed = raw.len() as u64;
        let crc = chunk_crc(&raw);
        let mut data = raw;
        let mut method = METHOD_STORE;
        if level != 0
            && data.len() > MIN_DEFLATE_ENTRY_BYTES
            && !decide_store(task.entry_name.as_bytes(), &data)
            && let Some(compressed) = self
                .small_entry_for(level)
                .compress_if_smaller(&data)
                .map_err(deflate_failure)?
        {
            method = METHOD_DEFLATE;
            data = compressed;
        }
        if let Some(password) = password {
            data = encrypt_packed(data, password.as_bytes(), salt);
        }
        Ok(UnitOutput::Buffered {
            data,
            method,
            crc,
            uncompressed,
        })
    }
}

/// 工作线程：从共享队列抢单，做完交回
fn zip_worker(
    jobs: WorkerQueue<WorkUnit>,
    results: mpsc::Sender<(u64, UnitResult)>,
    pool: Arc<BufferPool>,
) {
    let mut context = WorkerContext::new(pool);
    while let Some(unit) = jobs.pop() {
        let unit_id = unit.unit_id;
        // 工作线程 panic 不能让主线程干等（单子永远不到 = 死锁）：接住，按失败交回
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| context.run_unit(unit)))
                .unwrap_or_else(|_| Err(EngineError::Message(WORKER_LOST_TEXT.to_string())));
        if results.send((unit_id, outcome)).is_err() {
            return;
        }
    }
}

/// 整段加密并打包成「盐 + 校验值 + 密文 + 认证码」
fn encrypt_packed(mut payload: Vec<u8>, password: &[u8], salt: [u8; AES_SALT_LEN]) -> Vec<u8> {
    let mut encoder = AesEncoder::with_salt(password, salt);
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

fn deflate_failure(io_err: std::io::Error) -> EngineError {
    if cancel::is_cancel_error(&io_err) {
        EngineError::Cancelled
    } else {
        EngineError::Message(format!("压缩失败: {io_err}"))
    }
}

/// 派第 `chunk_idx` 块之前要不要等前面的块写完（HSA 栅栏）：只有真正进入决策临界区——
/// 本组有降档资格、尚未降档，且「前 k−LAG+1 块」的累计未压缩量已满 30MiB（再往前的累计
/// 根本不会触发降档）——才需要那份快照。其余时候放开满并发派单
fn hsa_snapshot_required(hsa_eligible: bool, downgraded: bool, chunk_idx: usize) -> bool {
    hsa_eligible
        && !downgraded
        && chunk_idx >= HSA_DECISION_LAG
        && (chunk_idx - HSA_DECISION_LAG + 1) as u64 * DEFLATE_CHUNK_BYTES as u64
            >= HSA_MIN_UNCOMP_BYTES
}

/// HSA 运行时降档判定（纯函数）：本组有资格，且这段累计已满 30MiB、压缩后仍 ≥ 原始的 98.5%
/// （不可压实证）→ 该降档
fn hsa_downgrade_due(hsa_eligible: bool, snapshot: (u64, u64)) -> bool {
    let (uncompressed, compressed) = snapshot;
    hsa_eligible
        && uncompressed >= HSA_MIN_UNCOMP_BYTES
        && u128::from(compressed) * u128::from(HSA_RATIO_DENOMINATOR)
            >= u128::from(uncompressed) * u128::from(HSA_RATIO_NUMERATOR)
}

/// 结合最新已写快照，从数学上判断「即便接下来 `missing_chunks` 块全部不可压，到目标检查点
/// 之前也绝不可能触及 98.5% 降档线」——成立时放开满并发派单而不被 8 块滞后栅栏锁死，同时
/// 严格保证最终产出与逐块等待快照逐字节完全一致
fn hsa_downgrade_impossible_by(latest_snapshot: (u64, u64), missing_chunks: usize) -> bool {
    let (uncompressed, compressed) = latest_snapshot;
    let threshold = u128::from(uncompressed) * u128::from(HSA_RATIO_NUMERATOR);
    let current = u128::from(compressed) * u128::from(HSA_RATIO_DENOMINATOR);
    if current >= threshold {
        return false;
    }
    let margin = threshold - current;
    let denom = u128::from(HSA_RATIO_DENOMINATOR);
    let gap = u128::from(HSA_RATIO_DENOMINATOR - HSA_RATIO_NUMERATOR);
    let worst_delta_per_chunk =
        gap * (DEFLATE_CHUNK_BYTES as u128) + denom * HSA_MAX_CHUNK_EXPANSION_BYTES;
    let max_total_rise = (missing_chunks as u128).saturating_mul(worst_delta_per_chunk);
    margin > max_total_rise
}

/// 大文件的分块数
fn chunk_count_of(size: u64) -> usize {
    size.div_ceil(DEFLATE_CHUNK_BYTES as u64) as usize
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
        let buffered_output = BufWriter::with_capacity(ZIP_OUTPUT_BUFFER_BYTES, &mut output_file);
        let store = ZipStore::new(buffered_output, options.comment.as_bytes())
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

/// 打开本条目的加密流（有密码才有）；盐是规划时取定的
fn open_encoder(entry: &PlannedEntry) -> Option<AesEncoder> {
    entry
        .password
        .as_deref()
        .map(|password| AesEncoder::with_salt(password.as_bytes(), entry.aes_salt))
}

/// AE-2 的 CRC 恒为 0（完整性靠认证码）
fn header_crc(entry: &PlannedEntry, crc: u32) -> u32 {
    if entry.password.is_some() { 0 } else { crc }
}

impl Orchestrator {
    fn new(
        worker_count: usize,
        level: DeflateLevel,
        output_path: String,
        entries: Vec<PlannedEntry>,
    ) -> Self {
        let (result_sender, results) = mpsc::channel::<(u64, UnitResult)>();
        // 队列容量 = 在飞窗口：派单从不阻塞，在飞单子数由窗口把关
        let jobs = WorkQueue::new(worker_count + WINDOW_EXTRA_SLOTS as usize);
        let pool = Arc::new(BufferPool::default());
        // 线程数不超过活儿的总数：小归档不起一屋子空线程
        let unit_total: usize = entries
            .iter()
            .map(|entry| match entry.plan {
                EntryPlan::Buffered => 1,
                EntryPlan::Chunked => chunk_count_of(entry.size),
                EntryPlan::Streamed => 0,
            })
            .sum();
        for _ in 0..worker_count.min(unit_total) {
            let thread_jobs = jobs.worker_handle();
            let thread_results = result_sender.clone();
            let thread_pool = Arc::clone(&pool);
            std::thread::spawn(move || zip_worker(thread_jobs, thread_results, thread_pool));
        }
        // 线程各留一个克隆，原句柄丢掉：全部线程结束时接收端才报 Disconnected
        drop(result_sender);
        let groups = entries
            .iter()
            .map(|entry| GroupState::new(chunk_count_of(entry.size)))
            .collect();
        Orchestrator {
            jobs,
            results,
            pending: BTreeMap::new(),
            pool,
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
            chunk_reader: None,
        }
    }

    /// 逐条写 + 收尾。出错时线程照常收工（队列作废、接收端丢掉：做完手头的活就退出）
    fn run(
        mut self,
        mut store: ZipStore<BufWriter<&mut File>>,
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

    /// 工作线程收工：作废队列，丢掉接收端
    fn shutdown(&mut self) {
        self.jobs.abort();
        self.pending.clear();
        self.results = mpsc::channel().1;
    }

    fn write_entries(
        &mut self,
        store: &mut ZipStore<BufWriter<&mut File>>,
        progress: &ProgressReporter,
    ) -> Result<(), EngineError> {
        for task_idx in 0..self.entries.len() {
            if cancel::is_cancel_requested() {
                return Err(EngineError::Cancelled);
            }
            self.fill_window()?;
            let entry = self.entries[task_idx].clone();
            match entry.plan {
                EntryPlan::Streamed => self.write_streamed_store(store, &entry)?,
                EntryPlan::Buffered => match self.take_result(self.buffered_unit_ids[task_idx])? {
                    UnitOutput::Buffered {
                        data,
                        method,
                        crc,
                        uncompressed,
                    } => self.write_buffered(store, &entry, &data, method, crc, uncompressed)?,
                    // 收集之后文件变大了：仍先按 level=0 / 魔数判断 Store，其余流式 deflate 到 EOF（密码照加）
                    UnitOutput::Grew => {
                        let header = read_header(Path::new(&entry.task.source_path))?;
                        if self.level == 0
                            || decide_store(entry.task.entry_name.as_bytes(), &header)
                        {
                            self.write_streamed_store(store, &entry)?;
                        } else {
                            self.write_streamed_deflate(store, &entry)?;
                        }
                    }
                    UnitOutput::Chunk { .. } => {
                        return Err(EngineError::Message(UNIT_KIND_MISMATCH_TEXT.to_string()));
                    }
                },
                EntryPlan::Chunked => self.write_chunked(store, task_idx, &entry)?,
            }
            progress.add_done_file();
            progress.add_done_bytes(entry.size as i64);
        }
        Ok(())
    }

    /// 把窗口填满：在飞单子数不到上限、且 HSA 栅栏允许时继续派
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
                        salt: entry.aes_salt,
                    })?;
                    self.buffered_unit_ids[task_idx] = unit_id;
                    self.dispatch_task += 1;
                }
                EntryPlan::Chunked => {
                    let chunk_idx = self.dispatch_chunk;
                    // 第 k 块的档位：`None` = HSA 栅栏还没到（这份决策要的快照还没写出来），先不派
                    let Some(chunk_level) = self.pending_chunk_level(task_idx, chunk_idx) else {
                        break;
                    };
                    let chunk_offset = chunk_idx as u64 * DEFLATE_CHUNK_BYTES as u64;
                    let chunk_len = DEFLATE_CHUNK_BYTES
                        .min((self.entries[task_idx].size - chunk_offset) as usize);
                    let is_last = chunk_idx + 1 == self.groups[task_idx].chunk_count;
                    let (chunk_data, dictionary) =
                        self.take_chunk_input(task_idx, chunk_len, is_last)?;
                    let unit_id = self.send_unit(UnitKind::Chunk {
                        chunk_data,
                        dictionary,
                        is_last,
                        level: chunk_level,
                    })?;
                    self.groups[task_idx].unit_ids.push(unit_id);
                    self.dispatch_chunk += 1;
                    if is_last {
                        self.dispatch_chunk = 0;
                        self.dispatch_task += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// 第 `chunk_idx` 块该用哪个档位。`None` = HSA 栅栏还没到：这一块的降档决策要看
    /// 「前 k−LAG+1 块」写完后的累计快照，且尚无法从已有累计余量排除降档可能。决策结果只看内容，
    /// 与线程快慢、线程数都无关
    fn pending_chunk_level(&mut self, task_idx: usize, chunk_idx: usize) -> Option<DeflateLevel> {
        let level = self.level;
        let hsa_eligible = self.entries[task_idx].hsa_eligible;
        let group = &mut self.groups[task_idx];
        if hsa_snapshot_required(hsa_eligible, group.downgraded, chunk_idx) {
            let target_idx = chunk_idx - HSA_DECISION_LAG;
            if let Some(snapshot) = group.snapshots.get(target_idx) {
                if hsa_downgrade_due(hsa_eligible, *snapshot) {
                    group.downgraded = true;
                }
            } else {
                let latest = group.snapshots.last().copied()?;
                let missing_chunks = target_idx + 1 - group.snapshots.len();
                if !hsa_downgrade_impossible_by(latest, missing_chunks) {
                    return None;
                }
            }
        }
        Some(if group.downgraded { 0 } else { level })
    }

    /// 读出分块条目的下一块：块数据 + 前一块尾部的字典。源文件只打开一次、顺序读
    /// （每块单独 open + seek 回退读字典的开销全省了）
    fn take_chunk_input(
        &mut self,
        task_idx: usize,
        chunk_len: usize,
        is_last: bool,
    ) -> Result<(Vec<u8>, Vec<u8>), EngineError> {
        if self
            .chunk_reader
            .as_ref()
            .is_none_or(|reader| reader.task_idx != task_idx)
        {
            let source_path = Path::new(&self.entries[task_idx].task.source_path).to_path_buf();
            let source_file = open_source(&source_path).map_err(entry_failure)?;
            #[cfg(test)]
            CHUNK_READER_OPENED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(source_path.clone());
            self.chunk_reader = Some(ChunkReader {
                task_idx,
                source_file,
                tail: Vec::new(),
                source_path,
            });
        }
        let pool = Arc::clone(&self.pool);
        let reader = self.chunk_reader.as_mut().expect("上一行刚建出来");
        // 上一块的尾部就是这一块的字典（首块没有字典）
        let dictionary = std::mem::take(&mut reader.tail);
        let mut chunk_data = pool.take(chunk_len);
        reader.read_exact(&mut chunk_data)?;
        if is_last {
            // 最后一块派出去：句柄随即关掉
            self.chunk_reader = None;
        } else {
            // 这一块的尾部留给下一块
            let tail_len = CHUNK_DICT_BYTES.min(chunk_data.len());
            let mut tail = pool.take(tail_len);
            tail.copy_from_slice(&chunk_data[chunk_data.len() - tail_len..]);
            reader.tail = tail;
        }
        Ok((chunk_data, dictionary))
    }

    /// 派一个单子，返回单号（队列容量 = 在飞窗口，这里从不阻塞）
    fn send_unit(&mut self, kind: UnitKind) -> Result<u64, EngineError> {
        let unit_id = self.dispatched_count;
        self.jobs.push(WorkUnit { unit_id, kind });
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
        store: &mut ZipStore<BufWriter<&mut File>>,
        entry: &PlannedEntry,
        method: u16,
        size_hint: u64,
    ) -> Result<EntrySlot, EngineError> {
        store
            .begin_entry(entry_meta(entry, method), size_hint)
            .map_err(|io_err| self.io_failure("写入文件失败", io_err))
    }

    /// 追加条目数据
    fn put(
        &self,
        store: &mut ZipStore<BufWriter<&mut File>>,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        store
            .write_data(bytes)
            .map_err(|io_err| self.io_failure("写入文件失败", io_err))
    }

    /// 条目收口：回填 CRC / 尺寸
    fn end(
        &self,
        store: &mut ZipStore<BufWriter<&mut File>>,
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
        store: &mut ZipStore<BufWriter<&mut File>>,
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

    /// 读满至多 `DEFLATE_CHUNK_BYTES`（到 EOF 为止），供动态长大文件的流式分块路径用
    fn read_full_chunk(
        &self,
        reader: &mut CancelAwareReader<'_, File>,
        source_path: &Path,
        buffer: &mut Vec<u8>,
    ) -> Result<(), EngineError> {
        buffer.clear();
        buffer.resize(DEFLATE_CHUNK_BYTES, 0);
        let mut filled = 0usize;
        while filled < DEFLATE_CHUNK_BYTES {
            let read_len = self.read_chunk(reader, source_path, &mut buffer[filled..])?;
            if read_len == 0 {
                break;
            }
            filled += read_len;
        }
        buffer.truncate(filled);
        Ok(())
    }

    /// 整条目：字节、CRC、尺寸全已就绪，直接顺序写完整局部头与数据（零 `seek`）
    fn write_buffered(
        &mut self,
        store: &mut ZipStore<BufWriter<&mut File>>,
        entry: &PlannedEntry,
        data: &[u8],
        method: u16,
        crc: u32,
        uncompressed: u64,
    ) -> Result<(), EngineError> {
        store
            .write_complete_entry(
                entry_meta(entry, method),
                header_crc(entry, crc),
                uncompressed,
                data,
            )
            .map_err(|io_err| self.io_failure("写入文件失败", io_err))
    }

    /// 顺序流式的 Store 条目（不可压的大文件）：原样拷贝，有密码就在路上加密
    fn write_streamed_store(
        &mut self,
        store: &mut ZipStore<BufWriter<&mut File>>,
        entry: &PlannedEntry,
    ) -> Result<(), EngineError> {
        let slot = self.begin(store, entry, METHOD_STORE, entry.size)?;
        let mut encoder = open_encoder(entry);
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

    /// 流式 deflate（收集之后变大的文件）：复用 128KB 分块 + 块级 stored 防膨胀 + HSA 运行时降档
    fn write_streamed_deflate(
        &mut self,
        store: &mut ZipStore<BufWriter<&mut File>>,
        entry: &PlannedEntry,
    ) -> Result<(), EngineError> {
        let source_path = Path::new(&entry.task.source_path);
        let current_size =
            std::fs::metadata(source_path).map_or(entry.size, |metadata| metadata.len());
        let slot = self.begin(store, entry, METHOD_DEFLATE, current_size)?;
        let mut encoder = open_encoder(entry);
        let mut overhead = 0u64;
        if let Some(stream_encoder) = &encoder {
            overhead += self.put_aes_header(store, stream_encoder)?;
        }
        let mut source_file = open_source(source_path).map_err(entry_failure)?;
        let mut reader = CancelAwareReader::new(&mut source_file);
        let mut crc = crc32fast::Hasher::new();
        let mut total = 0u64;
        let mut compressed_total = 0u64;
        let normal_deflater = ChunkDeflater::new(self.level);
        let stored_deflater = ChunkDeflater::new(0);
        let mut current = Vec::new();
        let mut next = Vec::new();
        let mut dictionary = Vec::new();
        self.read_full_chunk(&mut reader, source_path, &mut current)?;
        if current.is_empty() {
            let mut empty_stream = stored_deflater
                .compress(&[], true, &[])
                .map_err(deflate_failure)?;
            if let Some(stream_encoder) = &mut encoder {
                stream_encoder.encrypt(&mut empty_stream);
            }
            self.put(store, &empty_stream)?;
            compressed_total += empty_stream.len() as u64;
        } else {
            let hsa_eligible = !current.starts_with(PDF_MAGIC);
            let mut downgraded = false;
            loop {
                self.read_full_chunk(&mut reader, source_path, &mut next)?;
                let is_last = next.is_empty();
                if !downgraded && hsa_downgrade_due(hsa_eligible, (total, compressed_total)) {
                    downgraded = true;
                }
                let deflater = if downgraded {
                    &stored_deflater
                } else {
                    &normal_deflater
                };
                let mut compressed = deflater
                    .compress(&current, is_last, &dictionary)
                    .map_err(deflate_failure)?;
                crc.update(&current);
                total += current.len() as u64;
                if let Some(stream_encoder) = &mut encoder {
                    stream_encoder.encrypt(&mut compressed);
                }
                self.put(store, &compressed)?;
                compressed_total += compressed.len() as u64;
                if is_last {
                    break;
                }
                let tail_len = CHUNK_DICT_BYTES.min(current.len());
                dictionary.clear();
                dictionary.extend_from_slice(&current[current.len() - tail_len..]);
                std::mem::swap(&mut current, &mut next);
            }
        }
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
    /// （HSA 栅栏看的就是本组已写完的块）
    fn write_chunked(
        &mut self,
        store: &mut ZipStore<BufWriter<&mut File>>,
        task_idx: usize,
        entry: &PlannedEntry,
    ) -> Result<(), EngineError> {
        let slot = self.begin(store, entry, METHOD_DEFLATE, entry.size)?;
        let mut encoder = open_encoder(entry);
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
    #[cfg(unix)]
    use std::fs::Permissions;
    #[cfg(unix)]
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

    /// 扩充的现代高压缩格式：扩展名 + 真魔数才直通；伪造魔数（扩展名改错的纯文本）仍走 Deflate
    #[test]
    fn modern_format_magic_decisions() {
        // (扩展名, 文件头)：ZIP 容器派生 / ISO BMFF / JPEG XL / EBML / Ogg / lz4 / cab / wim
        let genuine: &[(&str, &[u8])] = &[
            ("a.docx", b"PK\x03\x04\x14\x00\x06\x00"),
            ("b.XLSX", b"PK\x03\x04"),
            ("c.pptx", b"PK\x03\x04"),
            ("d.apk", b"PK\x03\x04"),
            ("e.ipa", b"PK\x03\x04"),
            ("f.epub", b"PK\x03\x04"),
            ("g.whl", b"PK\x03\x04"),
            ("a.heic", b"\0\0\0\x18ftypheic\x00\x00\x00\x00"),
            ("b.HEIF", b"\0\0\0\x18ftypmif1"),
            ("c.avif", b"\0\0\x00\x1cftypavif"),
            ("a.jxl", b"\xff\x0a"),
            ("b.jxl", b"\0\0\0\x0cJXL \r\n\x87\n"),
            ("a.webm", b"\x1aE\xdf\xa3"),
            ("b.mkv", b"\x1aE\xdf\xa3"),
            ("a.opus", b"OggS\0\x02"),
            ("a.ogg", b"OggS"),
            ("a.lz4", b"\x04\x22\x4d\x18"),
            ("a.cab", b"MSCF"),
            ("a.wim", b"MSWIM\0\0\0"),
            ("b.esd", b"WLPWM\0\0\0"),
        ];
        for (name, header) in genuine {
            assert!(
                decide_store(name.as_bytes(), header),
                "{name}: 真魔数该直通"
            );
        }
        // 同一批扩展名配上纯文本内容：不直通
        for (name, _) in genuine {
            assert!(
                !decide_store(name.as_bytes(), "其实是文本".repeat(4).as_bytes()),
                "{name}: 伪造魔数不该直通"
            );
        }
        // 魔数差一个字节 / 头太短：不赌
        assert!(!decide_store(b"a.heic", b"\0\0\0\x18ftYpheic"));
        assert!(!decide_store(b"a.jxl", b"\xff\x0b"));
        assert!(!decide_store(b"a.wim", b"MSWIM"));
        assert!(!decide_store(b"a.jxl", b"\0\0\0\x0cJXL"));
    }

    /// HSA 降档线：满 30MiB 才看比值，比值 ≥98.5%（Bandizip v7.40 口径）才降
    #[test]
    fn hsa_decision_thresholds() {
        let mebibytes = |count: u64| count * MEBIBYTE as u64;
        assert!(
            hsa_downgrade_due(true, (mebibytes(30), mebibytes(30) + 5)),
            "压不动还变大：降"
        );
        // 31.25 MiB = 8000 × 4KiB：恰好 98.5%（7880/8000）与差一点点（7879/8000）
        let four_kib = 4 * 1024u64;
        assert!(
            hsa_downgrade_due(true, (8000 * four_kib, 7880 * four_kib)),
            "比值正好 98.5%：降"
        );
        assert!(
            !hsa_downgrade_due(true, (8000 * four_kib, 7879 * four_kib)),
            "省下超过 1.5% = 还值得压"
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

    /// HSA 栅栏：只有真正进入决策临界区（前 k−LAG+1 块累计满 30MiB = 240 块）才等快照；
    /// 30MiB 之前与降档之后都放开满并发派单
    #[test]
    fn hsa_barrier_only_in_the_decision_zone() {
        // 第 247 块（下标从 0 算）是第一块要看「前 240 块」累计的
        let first_gated =
            HSA_MIN_UNCOMP_BYTES as usize / DEFLATE_CHUNK_BYTES + HSA_DECISION_LAG - 1;
        assert_eq!(first_gated, 247);
        assert!(!hsa_snapshot_required(true, false, 0));
        assert!(!hsa_snapshot_required(true, false, first_gated - 1));
        assert!(hsa_snapshot_required(true, false, first_gated));
        assert!(hsa_snapshot_required(true, false, first_gated + 9_999));
        // 没资格（首块 %PDF）与已降档：不设栅栏
        assert!(!hsa_snapshot_required(false, false, first_gated));
        assert!(!hsa_snapshot_required(true, true, first_gated));
        assert!(!hsa_snapshot_required(true, true, first_gated + 9_999));
        // 滞后量是定值 8，不随并行上限变
        assert_eq!(HSA_DECISION_LAG, 8);
        assert_ne!(HSA_DECISION_LAG, COMPRESS_MAX_WORKERS);
    }

    /// 混合目录：方法选择、权限、UTF-8 标记、注释；同输入跨并行度逐字节一致；
    /// zip crate 与自家读侧（test / extract）都能读回
    #[test]
    fn mixed_directory_is_deterministic_and_round_trips() {
        let source = ScratchDir::new("mixed");
        let outputs = ScratchDir::new("mixed-out");
        std::fs::create_dir_all(source.path("proj/sub")).unwrap();
        std::fs::write(source.path("proj/a.txt"), "hello zip 中文".as_bytes()).unwrap();
        #[cfg(unix)]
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
        // 13 个字节各不相同的文本，deflate 压完反而更长：压胀回退 Store（7-Zip 同口径）
        assert_eq!(entries["proj/a.txt"].method, CompressionMethod::Stored);
        #[cfg(unix)]
        assert_eq!(entries["proj/a.txt"].unix_mode, Some(0o100_600));
        assert_eq!(entries["proj/a.txt"].data, "hello zip 中文".as_bytes());
        // 70KB 伪随机数据压不动：deflate 压完不比原样小，自动回退 Store（压胀回退，与
        // 7-Zip / Bandizip 同口径）——以前这里是 Deflated（比原样还大几十字节）
        assert_eq!(entries["proj/sub/b.bin"].method, CompressionMethod::Stored);
        assert_eq!(entries["proj/sub/b.bin"].data, binary);
        // 极小与空文件（<= 5B）直接落 Store（与 Bandizip / 7-Zip 同口径：0 字节免多占 2 字节空流）
        assert_eq!(
            entries["proj/empty.dat"].method,
            CompressionMethod::Stored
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
    #[cfg(unix)]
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
        let failure = plan_entry(&opts, &bad_name_task, &mut rand::rng())
            .unwrap_err()
            .to_string();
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

    /// 分块读取端打开某个源文件的次数（测试探针）
    fn chunk_reader_opens_for(source_path: &str) -> usize {
        CHUNK_READER_OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|opened| opened.to_string_lossy() == source_path)
            .count()
    }

    /// 非空的不可压小文件：deflate 压完不比原样小，自动回退 Store（内层方法如实写 Store——
    /// 加密条目也如此）；0 字节空文件保持 Deflate（两个字节的空流，与 Go 同口径）；
    /// 可压的照常 Deflate
    #[test]
    fn incompressible_small_file_falls_back_to_store() {
        let source = ScratchDir::new("store-fallback");
        let blob = random_bytes(200_000, 909);
        let text = text_bytes(200_000);
        std::fs::write(source.path("blob.bin"), &blob).unwrap();
        std::fs::write(source.path("empty.bin"), b"").unwrap();
        std::fs::write(source.path("text.txt"), &text).unwrap();
        for level in [1, 6, 9] {
            for (password, label) in [("", "plain"), ("pw 秘密", "locked")] {
                let output = source.path(&format!("out-{level}-{label}.zip"));
                let mut opts = options(
                    vec![
                        source.path("blob.bin"),
                        source.path("empty.bin"),
                        source.path("text.txt"),
                    ],
                    &output,
                );
                opts.level = level;
                opts.password = password.to_string();
                run(&opts);
                let entries = read_zip(&output, password);
                assert_eq!(
                    entries["blob.bin"].method,
                    CompressionMethod::Stored,
                    "level {level} {label}"
                );
                assert_eq!(entries["blob.bin"].data, blob);
                assert_eq!(
                    entries["empty.bin"].method,
                    CompressionMethod::Stored,
                    "level {level} {label}"
                );
                assert!(entries["empty.bin"].data.is_empty());
                assert_eq!(
                    entries["text.txt"].method,
                    CompressionMethod::Deflated,
                    "level {level} {label}"
                );
                assert_eq!(entries["text.txt"].data, text);
                // 自家读侧也认（内层方法写错就解不出来）
                let report = test_archive(&output, password).unwrap();
                assert!(report.failures.is_empty(), "{:?}", report.failures);
            }
        }
    }

    /// 现代高压缩格式端到端：真魔数的 docx / heic / jxl / webm 直通 Stored（包内就是原样），
    /// 同名扩展名的纯文本仍走 Deflate
    #[test]
    fn modern_formats_pass_through_as_stored() {
        let source = ScratchDir::new("modern-formats");
        let body = random_bytes(80_000, 1717);
        let genuine: Vec<(&str, Vec<u8>)> = vec![
            (
                "doc.docx",
                [b"PK\x03\x04".as_slice(), body.as_slice()].concat(),
            ),
            (
                "photo.heic",
                [b"\0\0\0\x18ftypheic".as_slice(), body.as_slice()].concat(),
            ),
            (
                "picture.jxl",
                [b"\xff\x0a".as_slice(), body.as_slice()].concat(),
            ),
            (
                "clip.webm",
                [b"\x1aE\xdf\xa3".as_slice(), body.as_slice()].concat(),
            ),
        ];
        let fake_text = "其实是文本内容".repeat(2_000).into_bytes();
        let fake: [(&str, Vec<u8>); 4] = [
            ("fake.docx", fake_text.clone()),
            ("fake.heic", fake_text.clone()),
            ("fake.jxl", fake_text.clone()),
            ("fake.webm", fake_text),
        ];
        let mut inputs = Vec::new();
        for (name, bytes) in genuine.iter().chain(fake.iter()) {
            std::fs::write(source.path(name), bytes).unwrap();
            inputs.push(source.path(name));
        }
        let output = source.path("out.zip");
        let opts = options(inputs, &output);
        run(&opts);
        let entries = read_zip(&output, "");
        assert_eq!(entries.len(), 8);
        for (name, bytes) in &genuine {
            assert_eq!(entries[*name].method, CompressionMethod::Stored, "{name}");
            assert_eq!(entries[*name].data, *bytes);
        }
        for (name, bytes) in &fake {
            assert_eq!(
                entries[*name].method,
                CompressionMethod::Deflated,
                "{name}: 伪造魔数不该直通"
            );
            assert_eq!(entries[*name].data, *bytes);
        }
    }

    /// 跨并行度逐字节一致：大可压文件 + >31MiB 随机前缀触发 HSA 降档的文件 + 回退 Store 的
    /// 小随机文件 + 密码表加密文件混合输入，`--jobs 1 / 4 / 16 / 64` 的产出归档逐字节完全一致。
    /// 盐在规划时按任务顺序取定（测试里换成定种子的随机源），HSA 决策只看内容，
    /// 各块产物与谁压、几个线程压都无关
    #[test]
    fn archive_is_byte_identical_across_jobs() {
        let source = ScratchDir::new("jobs-determinism");
        let outputs = ScratchDir::new("jobs-determinism-out");
        std::fs::create_dir_all(source.path("proj")).unwrap();
        let big_text = text_bytes(3 * MEBIBYTE + 123);
        std::fs::write(source.path("proj/big-text.txt"), &big_text).unwrap();
        // 252 块随机前缀（31.5MiB，过了 30MiB 降档线）+ 1MiB 文本：文本部分被降档成 Store 原样入包
        let mut mixed = random_bytes(252 * DEFLATE_CHUNK_BYTES, 5150);
        mixed.extend(text_bytes(MEBIBYTE));
        std::fs::write(source.path("proj/mixed.bin"), &mixed).unwrap();
        let small_random = random_bytes(70_000, 61);
        std::fs::write(source.path("proj/small-random.bin"), &small_random).unwrap();
        let secret = "机密内容".repeat(3_000);
        std::fs::write(source.path("proj/secret.txt"), secret.as_bytes()).unwrap();
        let table_path = source.path("table.txt");
        std::fs::write(&table_path, "secret.txt=开门密码\n").unwrap();
        let input = source.path("proj");

        let compress_with = |seed: u64, jobs: usize, output: &str| -> Vec<u8> {
            let mut opts = options(vec![input.clone()], output);
            opts.jobs = jobs;
            opts.password_resolver = Some(PasswordTable::parse_file(&table_path).unwrap());
            let stats = with_seeded_rng(seed, || run(&opts));
            assert_eq!(stats.file_count, 4);
            std::fs::read(output).unwrap()
        };
        let mut reference: Option<Vec<u8>> = None;
        for jobs in [1, 4, 16, 64] {
            let bytes = compress_with(0x5eed_0001, jobs, &outputs.path(&format!("out-{jobs}.zip")));
            match &reference {
                None => reference = Some(bytes),
                Some(expected) => assert_eq!(&bytes, expected, "jobs = {jobs}"),
            }
        }
        let archive_path = outputs.path("out-64.zip");
        let mut archive = zip::ZipArchive::new(File::open(&archive_path).unwrap()).unwrap();
        assert_eq!(
            archive
                .by_name("proj/small-random.bin")
                .unwrap()
                .compression(),
            CompressionMethod::Stored
        );
        let mixed_entry = archive.by_name("proj/mixed.bin").unwrap();
        assert_eq!(mixed_entry.compression(), CompressionMethod::Deflated);
        // 降档确实发生了：跟在随机前缀后面的文本原样入包
        assert!(
            mixed_entry.compressed_size() as usize > mixed.len() - 64 * 1024,
            "{}",
            mixed_entry.compressed_size()
        );
        drop(mixed_entry);
        assert_eq!(
            zip_read(&mut archive, "proj/big-text.txt", None).unwrap(),
            big_text
        );
        assert_eq!(
            zip_read(&mut archive, "proj/mixed.bin", None).unwrap(),
            mixed
        );
        assert_eq!(
            zip_read(&mut archive, "proj/small-random.bin", None).unwrap(),
            small_random
        );
        assert_eq!(
            zip_read(&mut archive, "proj/secret.txt", Some("开门密码".as_bytes())).unwrap(),
            secret.as_bytes()
        );
        // 换一个取盐的种子：归档字节随之变（确定性来自定种子的随机源，不是写死的常量）
        let reseeded = compress_with(0xd1ff_e5ed, 4, &outputs.path("out-reseeded.zip"));
        assert_ne!(reseeded, reference.expect("上面跑过"));
    }

    /// 某条目在中央目录里的压缩后字节数
    fn compressed_size(archive_path: &str, name: &str) -> usize {
        let mut archive = zip::ZipArchive::new(File::open(archive_path).unwrap()).unwrap();
        usize::try_from(archive.by_name(name).unwrap().compressed_size()).unwrap()
    }

    /// 高压档（level 7-9）：整条目小文件走 libdeflate——比 zlib 同档位压得小，zip crate 与自家
    /// 读侧都解得回，带密码的照样；大文件分块不受影响（仍 zlib-rs + 字典衔接，逐字节可复算）；
    /// 高压档下跨 `--jobs` 逐字节一致同样成立
    #[test]
    fn high_ratio_levels_use_libdeflate_for_small_entries() {
        use super::super::deflate::{deflate_all, deflate_chunk};

        let source = ScratchDir::new("high-ratio");
        let outputs = ScratchDir::new("high-ratio-out");
        std::fs::create_dir_all(source.path("proj")).unwrap();
        let text = text_bytes(200_003);
        let big = text_bytes(3 * MEBIBYTE + 7);
        std::fs::write(source.path("proj/a.txt"), &text).unwrap();
        std::fs::write(source.path("proj/big.txt"), &big).unwrap();
        let input = source.path("proj");
        let level_six_len = deflate_all(&text, 6).unwrap().len();

        for level in [7u32, 8, 9] {
            let mut reference: Option<Vec<u8>> = None;
            for jobs in [1usize, 4, 16] {
                let output = outputs.path(&format!("plain-{level}-{jobs}.zip"));
                let mut opts = options(vec![input.clone()], &output);
                opts.level = level;
                opts.jobs = jobs;
                assert_eq!(run(&opts).file_count, 2);
                let bytes = std::fs::read(&output).unwrap();
                match &reference {
                    None => reference = Some(bytes),
                    Some(expected) => assert_eq!(&bytes, expected, "level {level} jobs = {jobs}"),
                }
            }
            let plain = outputs.path(&format!("plain-{level}-16.zip"));
            let entries = read_zip(&plain, "");
            assert_eq!(entries["proj/a.txt"].data, text);
            assert_eq!(entries["proj/big.txt"].data, big);
            // 小条目：比 zlib 同档位小，也比 zlib 的 6 档小
            let small_len = compressed_size(&plain, "proj/a.txt");
            assert!(
                small_len < deflate_all(&text, level).unwrap().len() && small_len < level_six_len,
                "level {level}: {small_len}（zlib 6 档 {level_six_len}）"
            );
            // 大文件分块：仍是 zlib-rs + 32KB 字典衔接的产物
            let mut expected_big = Vec::new();
            for (chunk_idx, chunk_data) in big.chunks(DEFLATE_CHUNK_BYTES).enumerate() {
                let start = chunk_idx * DEFLATE_CHUNK_BYTES;
                let dict_start = start.saturating_sub(CHUNK_DICT_BYTES);
                expected_big.extend_from_slice(
                    &deflate_chunk(
                        chunk_data,
                        level,
                        start + chunk_data.len() == big.len(),
                        &big[dict_start..start],
                    )
                    .unwrap(),
                );
            }
            assert_eq!(
                compressed_size(&plain, "proj/big.txt"),
                expected_big.len(),
                "level {level}"
            );

            // 带密码：内层 Deflate + AES，自家读侧与 zip crate 都解得回
            let locked = outputs.path(&format!("locked-{level}.zip"));
            let mut opts = options(vec![input.clone()], &locked);
            opts.level = level;
            opts.password = "pw 秘密".to_string();
            run(&opts);
            let entries = read_zip(&locked, "pw 秘密");
            assert_eq!(entries["proj/a.txt"].data, text, "level {level}");
            assert_eq!(entries["proj/a.txt"].method, CompressionMethod::Deflated);
            assert!(
                test_archive(&locked, "pw 秘密")
                    .unwrap()
                    .failures
                    .is_empty()
            );
        }
    }

    /// 分块条目的源文件只打开一次（不是每块一次）；压缩期间源文件变短：明确报错、不留半成品
    #[test]
    fn chunked_source_is_opened_once_and_shrinking_is_rejected() {
        let source = ScratchDir::new("chunk-reader");
        let big_path = source.path("big.txt");
        let data = text_bytes(5 * DEFLATE_CHUNK_BYTES + 999);
        std::fs::write(&big_path, &data).unwrap();
        let output = source.path("out.zip");
        let opts = options(vec![big_path.clone()], &output);
        let opens_before = chunk_reader_opens_for(&big_path);
        run(&opts);
        assert_eq!(
            chunk_reader_opens_for(&big_path) - opens_before,
            1,
            "6 块只该打开一次源文件"
        );
        assert_eq!(read_zip(&output, "")["big.txt"].data, data);

        // 规划之后、压缩之前文件被截短：读到一半 EOF——报错并删掉半成品
        let shrunk_output = source.path("shrunk.zip");
        let shrunk_opts = options(vec![big_path.clone()], &shrunk_output);
        let tasks = collect_for_compress(&shrunk_opts, None).unwrap();
        let entries = plan_entries(&shrunk_opts, &tasks).unwrap();
        assert_eq!(entries[0].plan, EntryPlan::Chunked);
        std::fs::write(&big_path, &data[..2 * DEFLATE_CHUNK_BYTES + 5]).unwrap();
        let failure = compress_planned(&shrunk_opts, entries, None)
            .unwrap_err()
            .to_string();
        assert!(
            failure.starts_with("源文件在压缩期间被改动（变短了）: "),
            "{failure}"
        );
        assert!(!Path::new(&shrunk_output).exists(), "失败不留半成品");
    }

    /// 回归：`.pdf` 与 `.iso` 不放进静态 Store 直通表——可压缩的 PDF / ISO 正常走 Deflate 显著减体积，
    /// 不可压缩的小 PDF 自动回退 Store，且大 PDF 的 `%PDF` 魔数真正触发 `hsa_eligible == false`
    #[test]
    fn pdf_and_iso_are_compressed_while_pdf_stays_hsa_exempt() {
        assert!(!decide_store(b"report.pdf", b"%PDF-1.7\n%sample"));
        assert!(!decide_store(b"image.iso", b"\0\0\0\0CD001"));

        let source = ScratchDir::new("pdf-iso");
        let mut compressible_pdf = b"%PDF-1.7\n".to_vec();
        compressible_pdf.extend(text_bytes(350_000));
        let mut incompressible_pdf = b"%PDF-1.7\n".to_vec();
        incompressible_pdf.extend(random_bytes(80_000, 303));
        let compressible_iso = vec![0u8; 300_000];

        std::fs::write(source.path("big.pdf"), &compressible_pdf).unwrap();
        std::fs::write(source.path("packed.pdf"), &incompressible_pdf).unwrap();
        std::fs::write(source.path("disc.iso"), &compressible_iso).unwrap();

        let output = source.path("out.zip");
        let opts = options(
            vec![
                source.path("big.pdf"),
                source.path("packed.pdf"),
                source.path("disc.iso"),
            ],
            &output,
        );
        let tasks = collect_for_compress(&opts, None).unwrap();
        let planned = plan_entries(&opts, &tasks).unwrap();
        assert_eq!(planned[0].plan, EntryPlan::Chunked);
        assert!(!planned[0].hsa_eligible, "大 PDF 的 %PDF 豁免真正生效");
        assert_eq!(planned[2].plan, EntryPlan::Chunked);

        run(&opts);
        let entries = read_zip(&output, "");
        assert_eq!(entries["big.pdf"].method, CompressionMethod::Deflated);
        assert_eq!(entries["big.pdf"].data, compressible_pdf);
        assert!(compressed_size(&output, "big.pdf") < compressible_pdf.len() / 3);

        assert_eq!(entries["packed.pdf"].method, CompressionMethod::Stored);
        assert_eq!(entries["packed.pdf"].data, incompressible_pdf);

        assert_eq!(entries["disc.iso"].method, CompressionMethod::Deflated);
        assert_eq!(entries["disc.iso"].data, compressible_iso);
        assert!(compressed_size(&output, "disc.iso") < 2_000);
    }

    /// 回归：HSA 数学余量提前放行——满 30MiB 的可压缩大文件不再被滞后 8 块锁死并发，
    /// 且产出与单线程逐块等待完全逐字节一致
    #[test]
    fn hsa_surplus_bound_unlocks_full_concurrency_past_30mib() {
        let thirty_mib = HSA_MIN_UNCOMP_BYTES;
        // 50% 压缩率：即使后续 1000 块全部不可压也不可能触及 99% 线
        assert!(hsa_downgrade_impossible_by((thirty_mib, thirty_mib / 2), 1_000));
        // 已到 98.5%：绝不放行
        assert!(!hsa_downgrade_impossible_by(
            (
                thirty_mib,
                thirty_mib * HSA_RATIO_NUMERATOR / HSA_RATIO_DENOMINATOR
            ),
            1
        ));
        // 精确边界：余量刚好等于 missing × worst_delta 时不放行，多 1 字节即可放行
        let denom = u128::from(HSA_RATIO_DENOMINATOR);
        let gap = u128::from(HSA_RATIO_DENOMINATOR - HSA_RATIO_NUMERATOR);
        let worst_delta = gap * (DEFLATE_CHUNK_BYTES as u128) + denom * HSA_MAX_CHUNK_EXPANSION_BYTES;
        let threshold = u128::from(thirty_mib) * u128::from(HSA_RATIO_NUMERATOR);
        let exact_boundary_compressed = ((threshold - worst_delta) / denom) as u64;
        assert!(
            !hsa_downgrade_impossible_by((thirty_mib, exact_boundary_compressed + 1), 1),
            "余量不足一块最坏增量时必须等待快照"
        );
        assert!(
            hsa_downgrade_impossible_by((thirty_mib, exact_boundary_compressed), 1),
            "余量严格超过一块最坏增量时可安全放行"
        );

        // 端到端 32MiB 可压大文件：jobs=1 与 jobs=16 产出逐字节一致
        let source = ScratchDir::new("hsa-surplus-e2e");
        let big_compressible = text_bytes(32 * MEBIBYTE + 321);
        std::fs::write(source.path("log.txt"), &big_compressible).unwrap();
        let out_one = source.path("one.zip");
        let out_many = source.path("many.zip");
        let mut opts_one = options(vec![source.path("log.txt")], &out_one);
        opts_one.jobs = 1;
        let mut opts_many = options(vec![source.path("log.txt")], &out_many);
        opts_many.jobs = 16;
        run(&opts_one);
        run(&opts_many);
        assert_eq!(
            std::fs::read(&out_one).unwrap(),
            std::fs::read(&out_many).unwrap()
        );
    }

    /// 补充的已压缩老媒体格式：真魔数直通 Store；未压缩 FWS SWF、伪造头以及未压缩 PCM `.wav`/纯文本 `.ram` 均走 Deflate
    #[test]
    fn extended_media_formats_require_valid_magic_and_exclude_wav_ram() {
        let asf_guid = b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c";
        for (name, header) in [
            ("clip.3gp", b"\0\0\0\x14ftyp3gp4".as_slice()),
            ("clip.3g2", b"\0\0\0\x14ftyp3g2a".as_slice()),
            ("book.m4b", b"\0\0\0\x18ftypM4B ".as_slice()),
            ("stream.f4v", b"\0\0\0\x18ftypf4v ".as_slice()),
            ("video.flv", b"FLV\x01\x05\0\0\0\x09".as_slice()),
            ("anim_zlib.swf", b"CWS\x0a\0\0\0\0".as_slice()),
            ("anim_lzma.swf", b"ZWS\x0d\0\0\0\0".as_slice()),
            ("movie.rm", b".RMF\0\0\0\x12".as_slice()),
            ("movie.rmvb", b".RMF\0\0\0\x12".as_slice()),
            ("video.asf", asf_guid.as_slice()),
            ("video.wmv", asf_guid.as_slice()),
            ("audio.wma", asf_guid.as_slice()),
            ("track.ape", b"MAC \x98\x0f\0\0".as_slice()),
            ("track.wv", b"wvpk\x00\x10\0\0".as_slice()),
        ] {
            assert!(decide_store(name.as_bytes(), header), "{name} 真魔数应直通 Store");
            assert!(
                !decide_store(name.as_bytes(), b"plain text spoofed header 0123456789"),
                "{name} 假魔数不应直通"
            );
        }
        // 未压缩的 FWS SWF 必须走 Deflate
        assert!(!decide_store(b"uncompressed.swf", b"FWS\x0a\0\0\0\0"));
        // `.wav`（未压缩 PCM）与 `.ram`（纯文本 URL 列表）绝不纳入静态直存
        assert!(!decide_store(b"pcm.wav", b"RIFF\x24\x08\0\0WAVEfmt "));
        assert!(!decide_store(b"playlist.ram", b"rtsp://example.com/stream.rm\n"));
    }

    /// 极小条目（0B..=5B）直接 Store 不走 Deflate，且压缩小文件与大量条目零 seek 正常往返
    #[test]
    fn tiny_entries_store_directly_without_deflate() {
        let source = ScratchDir::new("tiny-store");
        std::fs::write(source.path("zero.bin"), b"").unwrap();
        std::fs::write(source.path("five.bin"), b"aaaaa").unwrap();
        std::fs::write(source.path("compressible.txt"), "aaaaaa".repeat(100)).unwrap();
        let output = source.path("out.zip");
        let opts = options(
            vec![
                source.path("zero.bin"),
                source.path("five.bin"),
                source.path("compressible.txt"),
            ],
            &output,
        );
        run(&opts);
        let entries = read_zip(&output, "");
        assert_eq!(entries["zero.bin"].method, CompressionMethod::Stored);
        assert!(entries["zero.bin"].data.is_empty());
        assert_eq!(entries["five.bin"].method, CompressionMethod::Stored);
        assert_eq!(entries["five.bin"].data, b"aaaaa");
        assert_eq!(
            entries["compressible.txt"].method,
            CompressionMethod::Deflated
        );
        assert_eq!(entries["compressible.txt"].data, "aaaaaa".repeat(100).as_bytes());
    }
}
