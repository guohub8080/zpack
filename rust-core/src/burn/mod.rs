//! 光盘刻录：枚举刻录机、把文件 / 目录做成光盘镜像、写进光盘。
//!
//! 设计（2026-12-10 用户定案「有专业 Rust 库就不复刻 Go」）：
//! - **镜像制作走纯 Rust 的 hadris**（[`master`]）：ISO9660 + Joliet + Rock Ridge，进程内完成、三个平台
//!   同一份代码；有超过 4 GiB 的文件时自动改做 ISO + UDF 桥
//! - **刻录本体没有 Rust 库**（唯一的候选 libburn-sys 是 GPL 的裸绑定，libburn 还不支持 mac）：各平台走
//!   系统自己的引擎。每个平台一组同签名的函数（枚举 / 刻录），流程只按序调用，不认平台（[`Backend`]）——
//!   macOS 的枚举直接调系统 DiscRecording.framework，刻录 / 擦除调 Apple 的 hdiutil / drutil；Linux 调
//!   xorriso；Windows 直调系统内置的 IMAPI2 COM 接口（含多区段续刻、进度回调与安全取消）
//!
//! 比 Go 版多做对的：没有刻录机时先说清楚、不白做一遍镜像；刻录失败的原因进 `error_info`（Go 只有
//! 「exit status 1」，原因落在可被整体丢弃的 stderr 里）；子进程的输出逐行带上时间戳走过程日志
//! （契约：stderr 的每一行都是 `[时间] 消息`）；`size_bytes` 是真正刻进光盘的镜像大小（Go 对目录输入
//! 报的是目录项自己的大小）；Ctrl+C 能停在制作镜像这一步，半成品随之删除；mac 上能点名第 N 台刻录机
//!
//! 这台开发机上没有光驱：枚举 / 校验 / 镜像制作都实测过，「真的刻进去」这一步没有硬件可验。

pub mod master;
mod staging;

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod unsupported;

use std::path::Path;

use crate::archive::cancel;

pub use master::{DiscFormat, DiscImage, master_image, sanitize_volume_id};

/// 过程日志出口（归档家族同款：进度线程也往这里发）
pub type Log = crate::archive::common::LogSink;

/// 光盘标准逻辑扇区字节数（CD / DVD / BD 数据轨道统一为 2048 字节）
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows", test))]
pub(super) const DISC_SECTOR_BYTES: u64 = 2048;

/// 一台刻录机（`burn devices` 的一行）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BurnDevice {
    /// 枚举顺序，`--device` 用它点名
    pub index: usize,
    /// 设备节点（mac 上要有介质才有 /dev/diskN，Linux 是 /dev/srN）；没有时是空串
    pub path: String,
    pub vendor: String,
    pub product: String,
    /// 介质类型：CD-R / DVD+RW / BD-RE……没有介质时是空串
    pub media: String,
    /// blank / appendable / full / no-media
    pub status: String,
    /// 光盘物理总容量（字节）；无介质或无法探测时为 None
    pub total_bytes: Option<u64>,
    /// 光盘物理已用字节数；无介质或无法探测时为 None
    pub used_bytes: Option<u64>,
    /// 光盘物理剩余可用字节数；无介质或无法探测时为 None
    pub free_bytes: Option<u64>,
    /// 平台自己的寻址串（mac 是 IORegistry 路径，Linux 是设备节点），刻录时原样交给引擎
    pub selector: String,
}

/// 刻录模式
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BurnMode {
    /// 多区段：烧完不封盘，以后还能追加（缺省）
    #[default]
    Multi,
    /// 单区段定稿：烧完封盘，兼容性最好（老设备只认封了盘的）
    Mastered,
    /// 优盘式 UDF 包写入
    Live,
}

impl BurnMode {
    pub fn as_str(self) -> &'static str {
        match self {
            BurnMode::Multi => "multi",
            BurnMode::Mastered => "mastered",
            BurnMode::Live => "live",
        }
    }

    /// 文本写法 → 模式；不认识返回 None
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "multi" => Some(BurnMode::Multi),
            "mastered" => Some(BurnMode::Mastered),
            "live" => Some(BurnMode::Live),
            _ => None,
        }
    }
}

/// 多区段续刻遇到光盘已有同名文件时的处理策略（同名文件夹始终自动合并子项）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BurnConflictPolicy {
    /// 自动改名并存（如 `报告.pdf` -> `报告-2.pdf`，保留原盘旧文件与新文件）
    #[default]
    Rename,
    /// 跳过同名文件（仅刻录光盘里尚不存在的新文件）
    Skip,
    /// 在新区段目录表中覆盖同名文件入口（打开光盘看到新版，但旧版占用的物理扇区仍保留、不释放空间）
    Overwrite,
    /// 开刻前检测到任何同名文件立即报错中止，不动激光
    Fail,
}

impl BurnConflictPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            BurnConflictPolicy::Rename => "rename",
            BurnConflictPolicy::Skip => "skip",
            BurnConflictPolicy::Overwrite => "overwrite",
            BurnConflictPolicy::Fail => "fail",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "rename" => Some(BurnConflictPolicy::Rename),
            "skip" => Some(BurnConflictPolicy::Skip),
            "overwrite" => Some(BurnConflictPolicy::Overwrite),
            "fail" => Some(BurnConflictPolicy::Fail),
            _ => None,
        }
    }
}

/// 刻录旗标
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BurnFlags {
    /// 第几台刻录机（`burn devices` 的序号；0 = 系统的默认刻录机）
    pub device: usize,
    /// 倍速；0 = 让引擎自己挑
    pub speed: u64,
    /// 卷标；None = 按输入所在目录的名字定
    pub volume_id: Option<String>,
    pub mode: BurnMode,
    /// 多区段续刻时的同名文件冲突策略
    pub on_conflict: BurnConflictPolicy,
    /// 烧完封盘（`--close`，或 `--mode mastered`）
    pub close: bool,
    /// 先擦除（RW 介质）
    pub blank: bool,
    /// 烧完不弹出
    pub no_eject: bool,
}

/// 一次刻录的结果（成功输出里的 data 载荷）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BurnOutcome {
    /// 刻进去的镜像的绝对路径（输入是目录 / 文件时，是那个用完即删的临时镜像）
    pub image: String,
    /// 镜像的字节数
    pub size_bytes: u64,
    pub mode: BurnMode,
    pub close: bool,
    pub blank: bool,
}

/// 本机一台刻录机都没有
pub const NO_BURNER: &str = "未检测到刻录机——本机没有光盘刻录设备；接上外接刻录机后再试（zpack burn devices 能看认没认出来）";

/// 镜像文件与其他输入混排
pub const MIXED_IMAGES: &str = "镜像文件（.iso/.img/.bin）只能单独刻录，不能与其他输入混排";

/// 优盘模式
pub const LIVE_MODE: &str = "暂不支持 --mode live（UDF 包写入的优盘模式）：现在的刻录引擎都做不了，请用 multi（多区段，烧完还能追加）";

/// 只能刻录普通文件与目录时的报错前缀
pub const UNSUPPORTED_INPUT: &str = "只能刻录普通文件与目录（也不是指向它们的符号链接）";

/// 镜像文件的扩展名：这种输入不重新制作镜像，原样刻进去
const IMAGE_EXTENSIONS: &[&str] = &[".iso", ".img", ".bin"];

/// 刻录前介质状态校验函数签名
type PreflightFn = fn(&BurnDevice, &BurnFlags) -> Result<(), String>;

/// 多区段续刻函数签名（返回 `Ok(None)` 时回落到常规制镜刻录）
type BurnAppendFn = fn(&AppendJob<'_>, &Log) -> Result<Option<BurnOutcome>, String>;

/// 一个平台的刻录引擎：每组函数同签名，流程按序调用
struct Backend {
    list_devices: fn() -> Result<Vec<BurnDevice>, String>,
    /// 可选：在制作镜像 / 暂存网络源前校验目标光驱介质状态，避免无盘、满盘或不支持续刻时白做一遍镜像
    preflight: Option<PreflightFn>,
    burn_image: fn(&BurnJob<'_>, &Log) -> Result<(), String>,
    /// 可选：直接把数据输入多区段续刻到已有会话的可追加光盘（返回 `Ok(None)` 时回落到常规制镜刻录）
    burn_append: Option<BurnAppendFn>,
}

#[cfg(target_os = "macos")]
const BACKEND: Backend = Backend {
    list_devices: macos::list_devices,
    preflight: Some(macos::preflight_media),
    burn_image: macos::burn_image,
    burn_append: None,
};

#[cfg(target_os = "linux")]
const BACKEND: Backend = Backend {
    list_devices: linux::list_devices,
    preflight: None,
    burn_image: linux::burn_image,
    burn_append: Some(linux::burn_append),
};

#[cfg(target_os = "windows")]
const BACKEND: Backend = Backend {
    list_devices: windows::list_devices,
    preflight: None,
    burn_image: windows::burn_image,
    burn_append: Some(windows::burn_append),
};

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const BACKEND: Backend = Backend {
    list_devices: unsupported::list_devices,
    preflight: None,
    burn_image: unsupported::burn_image,
    burn_append: None,
};

/// 交给平台引擎的一次镜像刻录
struct BurnJob<'a> {
    image_path: &'a Path,
    flags: &'a BurnFlags,
    device: &'a BurnDevice,
}

/// 交给平台引擎的一次多区段续刻（把新增文件 / 目录直接追加到可追加光盘的现有会话）
#[cfg_attr(not(any(target_os = "windows", target_os = "linux", test)), allow(dead_code))]
struct AppendJob<'a> {
    inputs: &'a [String],
    volume_id: Option<&'a str>,
    temp_dir: &'a str,
    flags: &'a BurnFlags,
    device: &'a BurnDevice,
}

/// 输入是哪一种：一个现成的镜像，或者要做成镜像的数据
#[derive(Debug, PartialEq, Eq)]
enum InputSource {
    Image(String),
    Data,
}

/// 枚举本机的刻录机与介质；一台都没有是空表，这个平台不支持时是 Err
pub fn list_devices() -> Result<Vec<BurnDevice>, String> {
    (BACKEND.list_devices)()
}

/// 刻录：`inputs` 是一个镜像文件，或者任意多个要刻进去的目录与文件。
/// `temp_dir` 是临时镜像的落点（空串 = 系统临时目录）
pub fn burn(
    inputs: &[String],
    flags: &BurnFlags,
    temp_dir: &str,
    log: &Log,
) -> Result<BurnOutcome, String> {
    burn_with(&BACKEND, inputs, flags, temp_dir, log)
}

/// [`burn`] 的本体，引擎由调用方给（单测换成一个不碰硬件的假引擎）
fn burn_with(
    backend: &Backend,
    raw_inputs: &[String],
    flags: &BurnFlags,
    temp_dir: &str,
    log: &Log,
) -> Result<BurnOutcome, String> {
    if raw_inputs.is_empty() {
        return Err("没有要刻录的输入".to_string());
    }
    let mut normalized_inputs = Vec::with_capacity(raw_inputs.len());
    for raw in raw_inputs {
        match crate::contract::gopath::resolve_smb_uri(raw)? {
            Some(mapped) => normalized_inputs.push(mapped),
            None => normalized_inputs.push(raw.clone()),
        }
    }
    let inputs = normalized_inputs.as_slice();
    let source = classify_inputs(inputs)?;
    if flags.mode == BurnMode::Live {
        return Err(LIVE_MODE.to_string());
    }
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    // 先看有没有刻录机、点名的那台在不在——没有就停在这里，不白做一遍镜像
    let devices = (backend.list_devices)()?;
    let device = select_device(&devices, flags.device)?;
    if let Some(preflight) = backend.preflight {
        preflight(device, flags)?;
    }

    match source {
        InputSource::Image(path) => {
            let size_bytes = std::fs::metadata(&path)
                .map_err(|err| {
                    format!(
                        "输入不存在: {path}: {}",
                        crate::contract::gopath::go_io_error_text(&err)
                    )
                })?
                .len();
            // 网络共享上的现成镜像先完整缓存到本机临时目录再开激光，杜绝网络抖动断流废盘
            let staged_guard = if crate::contract::gopath::is_network_path(Path::new(&path)) {
                Some(staging::stage_network_image(
                    Path::new(&path),
                    size_bytes,
                    temp_dir,
                    log,
                )?)
            } else {
                None
            };
            let burn_target = match &staged_guard {
                Some(staged) => staged.path(),
                None => Path::new(&path),
            };
            let job = BurnJob {
                image_path: burn_target,
                flags,
                device,
            };
            (backend.burn_image)(&job, log)?;
            Ok(BurnOutcome {
                image: absolute(&path),
                size_bytes,
                mode: flags.mode,
                close: flags.close,
                blank: flags.blank,
            })
        }
        InputSource::Data => {
            if device.status == "appendable"
                && !flags.blank
                && let Some(burn_append) = backend.burn_append
            {
                let append_job = AppendJob {
                    inputs,
                    volume_id: flags.volume_id.as_deref(),
                    temp_dir,
                    flags,
                    device,
                };
                if let Some(outcome) = burn_append(&append_job, log)? {
                    return Ok(outcome);
                }
            }
            let volume = resolve_volume_id(inputs, flags);
            if let Some(original) = volume.changed_from {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!(
                        "卷标只能用 A-Z、0-9 和下划线，已改成 {}（原是 {original}）",
                        volume.id
                    ),
                );
            }
            // 网络共享（SMB / NFS / Linux GVFS FUSE）输入先完整暂存到本机临时目录：
            // 既防止激光烧录途中网络抖动断流废盘，也规避 GVFS FUSE 虚拟 inode 干扰 hadris 树构建
            let staged_data =
                staging::stage_data_inputs_if_needed(inputs, true, u64::MAX, temp_dir, log)?;
            let image = master_image(&staged_data.resolved_inputs, &volume.id, temp_dir, log)?;
            crate::contract::emit_log(
                log.as_ref(),
                format!(
                    "镜像已生成: {}（{}，{}）",
                    image.path().display(),
                    crate::archive::common::format_bytes(image.size_bytes() as i64),
                    match image.format() {
                        DiscFormat::Iso => "ISO9660 + Joliet + Rock Ridge",
                        DiscFormat::IsoUdfBridge => "ISO9660 + UDF 桥（有超过 4 GiB 的文件）",
                    }
                ),
            );
            let job = BurnJob {
                image_path: image.path(),
                flags,
                device,
            };
            (backend.burn_image)(&job, log)?;
            Ok(BurnOutcome {
                image: image.path().to_string_lossy().into_owned(),
                size_bytes: image.size_bytes(),
                mode: flags.mode,
                close: flags.close,
                blank: flags.blank,
            })
        }
    }
}

/// 相对路径按当前目录补全（取不到当前目录时原样返回）
fn absolute(path: &str) -> String {
    crate::contract::gopath::abs(path).unwrap_or_else(|_| path.to_string())
}

/// 输入分类：每个都得存在；镜像文件只能单独一个；目录与普通文件是要做成镜像的数据
fn classify_inputs(inputs: &[String]) -> Result<InputSource, String> {
    let mut image_path: Option<String> = None;
    for input in inputs {
        let metadata = std::fs::metadata(input).map_err(|_| format!("输入不存在: {input}"))?;
        if metadata.is_dir() {
            continue;
        }
        if !metadata.is_file() {
            return Err(format!("{UNSUPPORTED_INPUT}: {input}"));
        }
        if looks_like_image(input) {
            image_path = Some(input.clone());
        }
    }
    if image_path.is_some() && inputs.len() > 1 {
        return Err(MIXED_IMAGES.to_string());
    }
    Ok(match image_path {
        Some(path) => InputSource::Image(path),
        None => InputSource::Data,
    })
}

/// 看扩展名（.iso / .img / .bin，不分大小写）
fn looks_like_image(path: &str) -> bool {
    let extension = crate::contract::gopath::ext(path).to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&extension.as_str())
}

/// 点名的第 `index` 台刻录机；一台都没有、或者序号超出范围都说清楚
fn select_device(devices: &[BurnDevice], index: usize) -> Result<&BurnDevice, String> {
    if devices.is_empty() {
        return Err(NO_BURNER.to_string());
    }
    devices.get(index).ok_or_else(|| {
        format!(
            "--device {index} 超出范围（共 {} 台，见 zpack burn devices）",
            devices.len()
        )
    })
}

/// 定下来的卷标，以及它因为清洗丢了字符时的原样（写日志用）
struct VolumeId {
    id: String,
    changed_from: Option<String>,
}

/// 卷标：给了 `--volid` 就用它；没给时取单个目录输入自己的名字，否则取输入所在目录的名字。
/// ISO9660 只收大写的 A-Z、0-9 和下划线——`--volid` 里有字符被丢掉时带出原样
fn resolve_volume_id(inputs: &[String], flags: &BurnFlags) -> VolumeId {
    let given = flags
        .volume_id
        .as_deref()
        .map(str::trim)
        .filter(|given| !given.is_empty());
    let Some(given) = given else {
        let named_dir = if inputs.len() == 1
            && std::fs::metadata(&inputs[0]).is_ok_and(|metadata| metadata.is_dir())
        {
            inputs[0].clone()
        } else {
            crate::contract::gopath::dir(&inputs[0])
        };
        let raw_leaf = crate::contract::gopath::base(&named_dir);
        let gvfs_share = crate::contract::gopath::gvfs_share_name(&named_dir);
        let candidate_label = if let Some(ref share_label) = gvfs_share
            && !share_label.is_empty()
        {
            share_label.as_str()
        } else if raw_leaf.is_empty()
            || raw_leaf == "."
            || raw_leaf == "/"
            || raw_leaf == "\\"
        {
            crate::contract::gopath::unc_share_name(&named_dir).unwrap_or(&raw_leaf)
        } else {
            &raw_leaf
        };
        return VolumeId {
            id: sanitize_volume_id(candidate_label),
            changed_from: None,
        };
    };
    let id = sanitize_volume_id(given);
    let changed_from = (id != given.to_ascii_uppercase()).then(|| given.to_string());
    VolumeId { id, changed_from }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn scratch_path(name: &str) -> String {
        std::env::temp_dir()
            .join(format!("zpack-burn-inputs-{}", std::process::id()))
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    /// 假引擎枚举出来的刻录机
    static FAKE_DEVICES: Mutex<Vec<BurnDevice>> = Mutex::new(Vec::new());

    /// 假引擎每次刻录记下的东西
    static FAKE_BURNED: Mutex<Vec<FakeBurn>> = Mutex::new(Vec::new());

    /// 假引擎刻录时要报的错
    static FAKE_BURN_ERROR: Mutex<Option<String>> = Mutex::new(None);

    /// ISO9660 主卷描述符所在的扇区（第 16 扇区）
    const PVD_SECTOR: usize = 16;

    /// 扇区的字节数
    const SECTOR_BYTES: usize = 2048;

    /// 卷标在主卷描述符里的起点
    const VOLUME_ID_OFFSET: usize = 40;

    /// 卷标字段的长（右补空格）
    const VOLUME_ID_BYTES: usize = 32;

    /// 假引擎记下的一次刻录：它拿到的镜像是什么样
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FakeBurn {
        image: String,
        size_bytes: u64,
        is_iso: bool,
        volume_id: String,
        device_index: usize,
    }

    fn fake_list_devices() -> Result<Vec<BurnDevice>, String> {
        Ok(FAKE_DEVICES.lock().expect("锁").clone())
    }

    /// 假的刻录：打开镜像看一眼（大小、魔数、卷标）记下来，不碰任何硬件
    fn fake_burn_image(job: &BurnJob<'_>, _log: &Log) -> Result<(), String> {
        let bytes = std::fs::read(job.image_path).unwrap_or_default();
        let volume_field = PVD_SECTOR * SECTOR_BYTES + VOLUME_ID_OFFSET;
        FAKE_BURNED.lock().expect("锁").push(FakeBurn {
            image: job.image_path.display().to_string(),
            size_bytes: bytes.len() as u64,
            is_iso: bytes.get(0x8001..0x8006) == Some(b"CD001"),
            volume_id: bytes
                .get(volume_field..volume_field + VOLUME_ID_BYTES)
                .map(|field| String::from_utf8_lossy(field).trim_end().to_string())
                .unwrap_or_default(),
            device_index: job.device.index,
        });
        match FAKE_BURN_ERROR.lock().expect("锁").clone() {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }

    fn burned() -> Vec<FakeBurn> {
        FAKE_BURNED.lock().expect("锁").clone()
    }

    fn logged(lines: &Mutex<Vec<String>>) -> Vec<String> {
        lines.lock().expect("日志锁").clone()
    }

    fn fake_device(index: usize) -> BurnDevice {
        BurnDevice {
            index,
            path: format!("/dev/sr{index}"),
            vendor: "Fake".to_string(),
            product: "Burner".to_string(),
            media: "DVD-R".to_string(),
            status: "blank".to_string(),
            total_bytes: Some(4_706_074_624),
            used_bytes: Some(0),
            free_bytes: Some(4_706_074_624),
            selector: format!("/dev/sr{index}"),
        }
    }

    /// 整个流程，引擎是假的（不碰硬件）：先看刻录机再做镜像；镜像做好交给引擎、刻完即删；
    /// 点名超出范围、刻录失败、单个文件、现成镜像、`--volid` 各走各的
    #[test]
    fn burn_flow_with_a_fake_engine() {
        let scratch = std::env::temp_dir().join(format!("zpack-burn-flow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(scratch.join("photos/子目录")).expect("建目录");
        std::fs::write(scratch.join("photos/one.txt"), "one").expect("写文件");
        std::fs::write(scratch.join("photos/子目录/照片 二.jpg"), "not a jpeg").expect("写文件");
        std::fs::write(scratch.join("loose.txt"), "loose").expect("写文件");
        let disc = scratch.join("disc.iso");
        std::fs::write(&disc, "not a real iso, only the name says so").expect("写文件");
        let temp = scratch.join("temp");
        std::fs::create_dir_all(&temp).expect("建临时目录");
        let temp_dir = temp.to_string_lossy().into_owned();
        // 临时目录里剩下的镜像（一刻完就该没有）
        let leftover_images = || -> Vec<String> {
            std::fs::read_dir(&temp)
                .expect("读临时目录")
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".iso"))
                .collect()
        };
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        let log: Log = Arc::new(move |line| {
            sink.lock().expect("日志锁").push(line.message.clone());
        });
        let backend = Backend {
            list_devices: fake_list_devices,
            preflight: None,
            burn_image: fake_burn_image,
            burn_append: None,
        };
        let burn = |inputs: &[&str], flags: &BurnFlags| {
            burn_with(&backend, &owned(inputs), flags, &temp_dir, &log)
        };
        let photos = scratch.join("photos").to_string_lossy().into_owned();
        let loose = scratch.join("loose.txt").to_string_lossy().into_owned();
        let disc_text = disc.to_string_lossy().into_owned();

        // 一台刻录机都没有：说清楚，不白做镜像
        let failure = burn(&[&photos], &BurnFlags::default()).expect_err("没有刻录机");
        assert_eq!(failure, NO_BURNER);
        assert!(burned().is_empty());
        assert!(leftover_images().is_empty());
        assert!(logged(&lines).is_empty());

        FAKE_DEVICES.lock().expect("锁").push(fake_device(0));
        FAKE_DEVICES.lock().expect("锁").push(fake_device(1));

        // 目录做成镜像交给引擎：大小对得上、是 ISO、卷标取目录名；刻完临时镜像即删
        let outcome = burn(&[&photos], &BurnFlags::default()).expect("刻成功");
        assert_eq!(outcome.mode, BurnMode::Multi);
        assert!(!outcome.close && !outcome.blank);
        assert_eq!(
            outcome.size_bytes % SECTOR_BYTES as u64,
            0,
            "镜像按扇区对齐"
        );
        assert!(outcome.image.starts_with(&temp_dir), "{}", outcome.image);
        assert_eq!(
            burned(),
            vec![FakeBurn {
                image: outcome.image.clone(),
                size_bytes: outcome.size_bytes,
                is_iso: true,
                volume_id: "PHOTOS".to_string(),
                device_index: 0,
            }]
        );
        assert!(!Path::new(&outcome.image).exists(), "刻完临时镜像即删");
        assert!(leftover_images().is_empty());
        let logs = logged(&lines);
        assert_eq!(logs.len(), 1, "{logs:?}");
        assert!(
            logs[0].starts_with(&format!("镜像已生成: {}（", outcome.image)),
            "{logs:?}"
        );
        FAKE_BURNED.lock().expect("锁").clear();
        lines.lock().expect("日志锁").clear();

        // 点名第 3 台（只有 2 台）：还没做镜像就停
        let flags = BurnFlags {
            device: 3,
            ..Default::default()
        };
        let failure = burn(&[&photos], &flags).expect_err("超出范围");
        assert_eq!(
            failure,
            "--device 3 超出范围（共 2 台，见 zpack burn devices）"
        );
        assert!(burned().is_empty());
        assert!(leftover_images().is_empty());

        // 点名第 2 台、封盘、先擦除；`--volid` 里有存不下的字符：卷标改了要说一声。
        // 单个普通文件也能刻
        let flags = BurnFlags {
            device: 1,
            close: true,
            blank: true,
            volume_id: Some("我的 photos".to_string()),
            ..Default::default()
        };
        let outcome = burn(&[&loose], &flags).expect("刻成功");
        assert!(outcome.close && outcome.blank);
        assert_eq!(outcome.mode, BurnMode::Multi);
        assert_eq!(
            burned(),
            vec![FakeBurn {
                image: outcome.image.clone(),
                size_bytes: outcome.size_bytes,
                is_iso: true,
                volume_id: "PHOTOS".to_string(),
                device_index: 1,
            }]
        );
        let logs = logged(&lines);
        assert_eq!(logs.len(), 2, "{logs:?}");
        assert_eq!(
            logs[0],
            "卷标只能用 A-Z、0-9 和下划线，已改成 PHOTOS（原是 我的 photos）"
        );
        assert!(
            logs[1].starts_with(&format!("镜像已生成: {}（", outcome.image)),
            "{logs:?}"
        );
        assert!(leftover_images().is_empty());
        FAKE_BURNED.lock().expect("锁").clear();
        lines.lock().expect("日志锁").clear();

        // 现成的镜像原样交给引擎：不重新做镜像，大小就是文件自己的大小，路径是绝对路径
        let outcome = burn(&[&disc_text], &BurnFlags::default()).expect("刻成功");
        let disc_size = std::fs::metadata(&disc).expect("看大小").len();
        assert_eq!(outcome.image, disc_text);
        assert_eq!(outcome.size_bytes, disc_size);
        assert_eq!(
            burned(),
            vec![FakeBurn {
                image: disc_text,
                size_bytes: disc_size,
                is_iso: false,
                volume_id: String::new(),
                device_index: 0,
            }]
        );
        assert!(logged(&lines).is_empty(), "现成的镜像不做镜像，不该有日志");
        FAKE_BURNED.lock().expect("锁").clear();

        // 刻录失败：原因原样带出，临时镜像不留
        *FAKE_BURN_ERROR.lock().expect("锁") = Some("激光坏了".to_string());
        let failure = burn(&[&photos], &BurnFlags::default()).expect_err("刻录失败");
        assert_eq!(failure, "激光坏了");
        assert!(leftover_images().is_empty(), "{:?}", leftover_images());
        *FAKE_BURN_ERROR.lock().expect("锁") = None;

        // 一个输入都没给
        assert_eq!(
            burn(&[], &BurnFlags::default()).unwrap_err(),
            "没有要刻录的输入"
        );

        FAKE_DEVICES.lock().expect("锁").clear();
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// 输入分类：每个都得存在；镜像文件只能单独一个；目录与普通文件是要做成镜像的数据
    #[test]
    fn inputs_are_classified() {
        let scratch =
            std::env::temp_dir().join(format!("zpack-burn-inputs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(scratch.join("dir")).expect("建目录");
        std::fs::write(scratch.join("a.txt"), "a").expect("写文件");
        std::fs::write(scratch.join("disc.ISO"), "CD001").expect("写文件");
        std::fs::write(scratch.join("image.bin"), "x").expect("写文件");

        assert_eq!(
            classify_inputs(&owned(&[&scratch_path("a.txt")])),
            Ok(InputSource::Data)
        );
        assert_eq!(
            classify_inputs(&owned(&[&scratch_path("dir"), &scratch_path("a.txt")])),
            Ok(InputSource::Data)
        );
        assert_eq!(
            classify_inputs(&owned(&[&scratch_path("disc.ISO")])),
            Ok(InputSource::Image(scratch_path("disc.ISO")))
        );
        assert_eq!(
            classify_inputs(&owned(&[
                &scratch_path("image.bin"),
                &scratch_path("a.txt")
            ])),
            Err(MIXED_IMAGES.to_string())
        );
        assert!(
            classify_inputs(&owned(&["/nonexistent-zpack-probe/x"]))
                .unwrap_err()
                .starts_with("输入不存在: ")
        );

        #[cfg(unix)]
        {
            let fifo = scratch_path("pipe");
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("mkfifo");
            assert!(status.success());
            assert_eq!(
                classify_inputs(&owned(&[&fifo])),
                Err(format!("{UNSUPPORTED_INPUT}: {fifo}"))
            );
        }

        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// 卷标：给了就用给的（只是大小写变了不算丢字符）；没给时取单个目录输入自己的名字，
    /// 多个输入取它们所在目录的名字
    #[test]
    fn volume_id_resolution() {
        let flags = |volume_id: &str| BurnFlags {
            volume_id: Some(volume_id.to_string()),
            ..Default::default()
        };
        let named_dir = std::env::temp_dir()
            .join("holiday photos 2026")
            .join("a.txt")
            .to_string_lossy()
            .into_owned();

        // `--volid` 全是空白 = 没给
        let by_dir = resolve_volume_id(&owned(&[&named_dir]), &flags("  "));
        assert_eq!(by_dir.id, "HOLIDAYPHOTOS2026");
        assert_eq!(by_dir.changed_from, None);
        let by_default = resolve_volume_id(&owned(&[&named_dir]), &BurnFlags::default());
        assert_eq!(by_default.id, "HOLIDAYPHOTOS2026");

        // 只是大小写变了不算丢字符；空格被丢掉了要说一声
        let uppercased_only = resolve_volume_id(&owned(&[&named_dir]), &flags("Holiday"));
        assert_eq!(uppercased_only.id, "HOLIDAY");
        assert_eq!(uppercased_only.changed_from, None);
        let spaced = resolve_volume_id(&owned(&[&named_dir]), &flags(" holiday 2026 "));
        assert_eq!(spaced.id, "HOLIDAY2026");
        assert_eq!(spaced.changed_from.as_deref(), Some("holiday 2026"));

        let dropped = resolve_volume_id(&owned(&[&named_dir]), &flags("我的 photos"));
        assert_eq!(dropped.id, "PHOTOS");
        assert_eq!(dropped.changed_from.as_deref(), Some("我的 photos"));

        assert_eq!(BurnMode::parse("mastered"), Some(BurnMode::Mastered));
        assert_eq!(BurnMode::parse("Live"), None);
        assert_eq!(BurnMode::Mastered.as_str(), "mastered");
    }

    /// 点名刻录机：一台都没有、序号超出范围各有一句
    #[test]
    fn device_selection() {
        let device = fake_device(0);
        assert_eq!(select_device(&[], 0).unwrap_err(), NO_BURNER);
        assert_eq!(
            select_device(std::slice::from_ref(&device), 0).unwrap(),
            &device
        );
        assert_eq!(
            select_device(&[device], 5).unwrap_err(),
            "--device 5 超出范围（共 1 台，见 zpack burn devices）"
        );
    }

    /// 可追加光盘优先走 `burn_append` 续刻（不生成临时 ISO）；`--blank` 或返回 `Ok(None)` 时回落常规制镜
    #[test]
    fn appendable_disc_routes_through_append_hook() {
        static APPEND_CALLS: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());
        static APPEND_RETURN_NONE: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);

        fn fake_appendable_list() -> Result<Vec<BurnDevice>, String> {
            let mut dev = fake_device(0);
            dev.status = "appendable".to_string();
            Ok(vec![dev])
        }

        fn fake_burn_append(job: &AppendJob<'_>, _log: &Log) -> Result<Option<BurnOutcome>, String> {
            APPEND_CALLS
                .lock()
                .expect("续刻锁")
                .push(job.inputs.to_vec());
            if APPEND_RETURN_NONE.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(None);
            }
            Ok(Some(BurnOutcome {
                image: "imapi2-session:E:\\".to_string(),
                size_bytes: 4096,
                mode: job.flags.mode,
                close: job.flags.close,
                blank: job.flags.blank,
            }))
        }

        fn fake_noop_image(_job: &BurnJob<'_>, _log: &Log) -> Result<(), String> {
            Ok(())
        }

        let scratch =
            std::env::temp_dir().join(format!("zpack-burn-append-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("建目录");
        let file = scratch.join("note.txt");
        std::fs::write(&file, "hello").expect("写文件");
        let file_text = file.to_string_lossy().into_owned();
        let temp_dir = scratch.join("tmp").to_string_lossy().into_owned();

        let log: Log = Arc::new(|_| {});
        let backend = Backend {
            list_devices: fake_appendable_list,
            preflight: None,
            burn_image: fake_noop_image,
            burn_append: Some(fake_burn_append),
        };

        // 1) appendable 且未带 --blank：直走 burn_append，不建临时目录
        let outcome = burn_with(
            &backend,
            std::slice::from_ref(&file_text),
            &BurnFlags::default(),
            &temp_dir,
            &log,
        )
        .expect("续刻成功");
        assert_eq!(outcome.image, "imapi2-session:E:\\");
        assert_eq!(outcome.size_bytes, 4096);
        assert!(!Path::new(&temp_dir).exists(), "直走续刻不应创建临时镜像目录");
        assert_eq!(APPEND_CALLS.lock().expect("续刻锁").len(), 1);

        // 2) 带 --blank 时跳过 burn_append，走常规制镜刻录
        let blank_flags = BurnFlags {
            blank: true,
            ..Default::default()
        };
        let outcome = burn_with(
            &backend,
            std::slice::from_ref(&file_text),
            &blank_flags,
            &temp_dir,
            &log,
        )
        .expect("擦除重写成功");
        assert!(outcome.image.starts_with(&temp_dir));
        assert_eq!(APPEND_CALLS.lock().expect("续刻锁").len(), 1);

        // 3) burn_append 返回 Ok(None) 时自动回落常规制镜刻录
        APPEND_RETURN_NONE.store(true, std::sync::atomic::Ordering::SeqCst);
        let outcome = burn_with(&backend, &[file_text], &BurnFlags::default(), &temp_dir, &log)
            .expect("回落制镜成功");
        assert!(outcome.image.starts_with(&temp_dir));
        assert_eq!(APPEND_CALLS.lock().expect("续刻锁").len(), 2);

        APPEND_CALLS.lock().expect("续刻锁").clear();
        APPEND_RETURN_NONE.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
