//! macOS 的刻录引擎。
//!
//! - **枚举**直接调系统 DiscRecording.framework 的 C 接口（drutil / hdiutil / 访达的刻录用的都是它）：
//!   拿到的是结构化的字典——厂商、型号、介质类型、空白还是可追加，不用去解析 drutil 的文本列
//! - **刻录 / 擦除**调 Apple 自己的 hdiutil burn / drutil erase。框架自己的刻录接口是异步的，轨道的数据
//!   要由回调一块一块喂进去；那等于把激光那一步交给一段没法在没有光驱的机器上验证的代码，而刻坏一张盘的
//!   代价（一张废盘）比多起一个子进程高得多
//!
//! 这台开发机上没有光驱：枚举返回空表、点名与报错的路径实测过；「真的刻进去」没有硬件可验。
//! 头文件在 SDK 的 DiscRecording.framework/Headers 里（DRCoreDevice.h / DRDevice.h）。

use std::ffi::{CStr, c_char, c_void};
use std::os::raw::c_long;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{BurnDevice, BurnFlags, BurnJob, DISC_SECTOR_BYTES, Log};
use crate::archive::common::render_progress_bar;
use crate::process::{RunOutput, run_with_lines};

/// CoreFoundation 64 位有符号整数类型标识（`kCFNumberSInt64Type`）
const CF_NUMBER_SINT64_TYPE: c_long = 4;

/// `hdiutil -puppetstrings` 百分比行前缀
const PUPPET_PERCENT_PREFIX: &str = "PERCENT:";

/// `hdiutil -puppetstrings` 阶段文案行前缀
const PUPPET_MESSAGE_PREFIX: &str = "MESSAGE:";

/// 刻录进度条字符宽度（与归档、镜像制作及 Windows IMAPI2 保持一致）
const PROGRESS_BAR_WIDTH: usize = 30;

/// 刻录进度日志最小发送间隔（避免 `-puppetstrings` 高频刷屏）
const PROGRESS_INTERVAL: Duration = Duration::from_secs(2);

/// 进度变化最小阈值（百分点），避免反复输出相同百分比
const PROGRESS_MIN_DELTA: f64 = 0.1;

/// CoreFoundation 的 UTF-8 编码号（kCFStringEncodingUTF8）
const UTF8_ENCODING: u32 = 0x0800_0100;

/// 读 CFString 用的缓冲区（IORegistry 路径有两三百字符）
const STRING_BUFFER_BYTES: usize = 4096;

/// 没有介质时的状态常量名（框架里这个常量的字符串内容就是它自己的名字；比不了指针时按文本比）
const MEDIA_STATE_NONE: &str = "DRDeviceMediaStateNone";

/// 介质在换盘 / 识别中
const MEDIA_STATE_IN_TRANSITION: &str = "DRDeviceMediaStateInTransition";

/// 点名的刻录机没有可供 hdiutil 寻址的路径
const NO_DEVICE_PATH: &str = "这台刻录机没有可供 hdiutil 寻址的路径，没法点名刻录";

/// 框架给的介质类型常量名 → 给人看的写法
const MEDIA_TYPES: &[(&str, &str)] = &[
    ("DRDeviceMediaTypeCDROM", "CD-ROM"),
    ("DRDeviceMediaTypeCDR", "CD-R"),
    ("DRDeviceMediaTypeCDRW", "CD-RW"),
    ("DRDeviceMediaTypeDVDROM", "DVD-ROM"),
    ("DRDeviceMediaTypeDVDRAM", "DVD-RAM"),
    ("DRDeviceMediaTypeDVDR", "DVD-R"),
    ("DRDeviceMediaTypeDVDRDualLayer", "DVD-R DL"),
    ("DRDeviceMediaTypeDVDRW", "DVD-RW"),
    ("DRDeviceMediaTypeDVDRWDualLayer", "DVD-RW DL"),
    ("DRDeviceMediaTypeDVDPlusR", "DVD+R"),
    ("DRDeviceMediaTypeDVDPlusRDoubleLayer", "DVD+R DL"),
    ("DRDeviceMediaTypeDVDPlusRW", "DVD+RW"),
    ("DRDeviceMediaTypeDVDPlusRWDoubleLayer", "DVD+RW DL"),
    ("DRDeviceMediaTypeBDR", "BD-R"),
    ("DRDeviceMediaTypeBDRE", "BD-RE"),
    ("DRDeviceMediaTypeBDROM", "BD-ROM"),
];

/// 介质类型常量名的公共前缀
const MEDIA_TYPE_PREFIX: &str = "DRDeviceMediaType";

/// 一个 CoreFoundation 对象（不透明指针）
type RawRef = *const c_void;

/// CFString 的不透明类型：框架的键常量是它的指针
#[repr(C)]
struct CFString(c_void);

// 生产代码只读框架给的对象：取值、认类型、释放
#[allow(non_snake_case)]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: RawRef;
    static kCFBooleanFalse: RawRef;
    fn CFArrayGetCount(array: RawRef) -> c_long;
    fn CFArrayGetValueAtIndex(array: RawRef, index: c_long) -> RawRef;
    fn CFDictionaryGetValue(dictionary: RawRef, key: RawRef) -> RawRef;
    fn CFGetTypeID(value: RawRef) -> usize;
    fn CFRelease(value: RawRef);
    fn CFStringGetCString(string: RawRef, buffer: *mut c_char, size: c_long, encoding: u32) -> u8;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: RawRef, number_type: c_long, value_ptr: *mut c_void) -> u8;
}

#[allow(non_snake_case)]
#[link(name = "DiscRecording", kind = "framework")]
unsafe extern "C" {
    static DRDeviceVendorNameKey: *const CFString;
    static DRDeviceProductNameKey: *const CFString;
    static DRDeviceIORegistryEntryPathKey: *const CFString;
    static DRDeviceMediaBSDNameKey: *const CFString;
    static DRDeviceMediaStateKey: *const CFString;
    static DRDeviceMediaStateInTransition: *const CFString;
    static DRDeviceMediaStateNone: *const CFString;
    static DRDeviceMediaInfoKey: *const CFString;
    static DRDeviceMediaIsBlankKey: *const CFString;
    static DRDeviceMediaIsAppendableKey: *const CFString;
    static DRDeviceMediaBlocksUsedKey: *const CFString;
    static DRDeviceMediaBlocksFreeKey: *const CFString;
    static DRDeviceMediaBlocksOverwritableKey: *const CFString;
    static DRDeviceMediaTypeKey: *const CFString;
    fn DRCopyDeviceArray() -> RawRef;
    fn DRDeviceCopyInfo(device: RawRef) -> RawRef;
    fn DRDeviceCopyStatus(device: RawRef) -> RawRef;
}

/// 框架的键常量 → CoreFoundation 对象指针（C 的静态量要在 unsafe 里读）
macro_rules! key {
    ($constant:ident) => {{
        // SAFETY: 读框架的静态常量（进程活着期间一直有效）
        unsafe { $constant as RawRef }
    }};
}

/// 枚举本机的刻录机与介质：每台两份字典——设备信息（厂商 / 型号 / IORegistry 路径）与当前状态
/// （介质类型、空白 / 可追加、介质的设备节点）
pub(super) fn list_devices() -> Result<Vec<BurnDevice>, String> {
    // SAFETY: 都是框架的 C 接口，参数如实传入；返回的数组、字典由 Owned 负责释放
    let devices = Owned::new(unsafe { DRCopyDeviceArray() });
    let Some(devices) = devices.get() else {
        return Ok(Vec::new());
    };
    let count = unsafe { CFArrayGetCount(devices) };
    Ok((0..count)
        .map(|index| {
            // SAFETY: index 小于数组长度
            let device = unsafe { CFArrayGetValueAtIndex(devices, index) };
            let info = Owned::new(unsafe { DRDeviceCopyInfo(device) });
            let status = Owned::new(unsafe { DRDeviceCopyStatus(device) });
            device_row(index as usize, info.get(), status.get())
        })
        .collect())
}

/// 两份字典 → 一行；缺的字段留空（JSON 里不出）
fn device_row(index: usize, info: Option<RawRef>, status: Option<RawRef>) -> BurnDevice {
    let media_info = dictionary_value(status, key!(DRDeviceMediaInfoKey));
    let resolved_status = media_status(status, media_info);
    // `DRDeviceMediaBSDNameKey` 在 macOS SDK 中位于 `DRDeviceMediaInfoKey` 子字典下，同时保留顶层 `status` 回退
    let bsd_name = string_value(
        dictionary_value(media_info, key!(DRDeviceMediaBSDNameKey))
            .or_else(|| dictionary_value(status, key!(DRDeviceMediaBSDNameKey))),
    );
    let (total_bytes, used_bytes, free_bytes) = media_capacity(resolved_status, media_info);
    BurnDevice {
        index,
        path: bsd_name
            .map(|name| Path::new("/dev").join(name).to_string_lossy().into_owned())
            .unwrap_or_default(),
        vendor: string_value(dictionary_value(info, key!(DRDeviceVendorNameKey)))
            .unwrap_or_default(),
        product: string_value(dictionary_value(info, key!(DRDeviceProductNameKey)))
            .unwrap_or_default(),
        media: string_value(dictionary_value(media_info, key!(DRDeviceMediaTypeKey)))
            .map(|raw| media_type_name(&raw))
            .unwrap_or_default(),
        status: resolved_status.to_string(),
        total_bytes,
        used_bytes,
        free_bytes,
        selector: string_value(dictionary_value(info, key!(DRDeviceIORegistryEntryPathKey)))
            .unwrap_or_default(),
    }
}

/// 从 `media_info` 读取物理介质总容量、已用字节数与剩余可用字节数（单位：2048 B 逻辑扇区）
fn media_capacity(
    resolved_status: &str,
    media_info: Option<RawRef>,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    if resolved_status == "no-media" || media_info.is_none() {
        return (None, None, None);
    }
    let used = number_u64(dictionary_value(
        media_info,
        key!(DRDeviceMediaBlocksUsedKey),
    ))
    .map(|blocks| blocks.saturating_mul(DISC_SECTOR_BYTES));
    let free = number_u64(dictionary_value(
        media_info,
        key!(DRDeviceMediaBlocksFreeKey),
    ))
    .map(|blocks| blocks.saturating_mul(DISC_SECTOR_BYTES));
    let overwritable = number_u64(dictionary_value(
        media_info,
        key!(DRDeviceMediaBlocksOverwritableKey),
    ))
    .map(|blocks| blocks.saturating_mul(DISC_SECTOR_BYTES));

    if resolved_status == "blank" {
        let capacity = free
            .filter(|&bytes| bytes > 0)
            .or_else(|| overwritable.filter(|&bytes| bytes > 0));
        return match capacity {
            Some(total) => (Some(total), Some(0), Some(total)),
            None => (None, None, None),
        };
    }

    let used_val = used.unwrap_or(0);
    let free_val = free.unwrap_or(0);
    let overwritable_val = overwritable.unwrap_or(0);
    let combined = used_val.saturating_add(free_val);
    if combined > 0 {
        let total = combined.max(overwritable_val);
        (Some(total), Some(used_val), Some(free_val))
    } else if overwritable_val > 0 {
        (Some(overwritable_val), Some(0), Some(overwritable_val))
    } else {
        (None, None, None)
    }
}

/// 介质状态：没有介质（或者正在换盘）是 no-media，空白是 blank，还能追加是 appendable，其余是 full。
/// 「没有介质」既认指针也认文本——框架里这个常量的字符串内容就是它自己的名字，万一哪天不是了指针还认得
fn media_status(status: Option<RawRef>, media_info: Option<RawRef>) -> &'static str {
    let state = dictionary_value(status, key!(DRDeviceMediaStateKey));
    let state_text = string_value(state);
    let no_media = state.is_none()
        || state == Some(key!(DRDeviceMediaStateNone))
        || state == Some(key!(DRDeviceMediaStateInTransition))
        || state_text.as_deref() == Some(MEDIA_STATE_NONE)
        || state_text.as_deref() == Some(MEDIA_STATE_IN_TRANSITION);
    if no_media || media_info.is_none() {
        return "no-media";
    }
    if boolean_value(dictionary_value(media_info, key!(DRDeviceMediaIsBlankKey))) == Some(true) {
        "blank"
    } else if boolean_value(dictionary_value(
        media_info,
        key!(DRDeviceMediaIsAppendableKey),
    )) == Some(true)
    {
        "appendable"
    } else {
        "full"
    }
}

/// 介质类型常量（DRDeviceMediaTypeDVDPlusRW 这样的名字）→ 给人看的写法；不认识的去掉前缀原样给
fn media_type_name(raw: &str) -> String {
    for (constant, label) in MEDIA_TYPES {
        if raw == *constant {
            return label.to_string();
        }
    }
    raw.strip_prefix(MEDIA_TYPE_PREFIX)
        .unwrap_or(raw)
        .to_string()
}

/// 字典里这个键的值；字典为空、键不存在都是 None
fn dictionary_value(dictionary: Option<RawRef>, key: RawRef) -> Option<RawRef> {
    let dictionary = dictionary?;
    // SAFETY: dictionary 来自框架（或测试里 CFDictionaryCreate），key 是框架的字符串常量
    let value = unsafe { CFDictionaryGetValue(dictionary, key) };
    (!value.is_null()).then_some(value)
}

/// CFString → 文本；不是字符串、装不下缓冲区都是 None
fn string_value(value: Option<RawRef>) -> Option<String> {
    let value = value?;
    // SAFETY: CFGetTypeID 对任何 CoreFoundation 对象都能调
    if unsafe { CFGetTypeID(value) } != unsafe { CFStringGetTypeID() } {
        return None;
    }
    let mut buffer = [0 as c_char; STRING_BUFFER_BYTES];
    // SAFETY: 缓冲区的大小如实传入，value 刚确认是 CFString
    let copied = unsafe {
        CFStringGetCString(
            value,
            buffer.as_mut_ptr(),
            buffer.len() as c_long,
            UTF8_ENCODING,
        )
    };
    if copied == 0 {
        return None;
    }
    // SAFETY: CFStringGetCString 成时写了 NUL 结尾
    Some(
        unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// CFBoolean → bool；不是布尔值是 None
fn boolean_value(value: Option<RawRef>) -> Option<bool> {
    let value = value?;
    // SAFETY: 先和两个布尔常量比指针，是的话才是 CFBoolean
    if std::ptr::eq(value, unsafe { kCFBooleanTrue }) {
        Some(true)
    } else if std::ptr::eq(value, unsafe { kCFBooleanFalse }) {
        Some(false)
    } else {
        None
    }
}

/// CFNumber → u64；不是数字或为负数是 None
fn number_u64(value: Option<RawRef>) -> Option<u64> {
    let value = value?;
    // SAFETY: CFGetTypeID 对任何 CoreFoundation 对象都可调用
    if unsafe { CFGetTypeID(value) } != unsafe { CFNumberGetTypeID() } {
        return None;
    }
    let mut raw_value: i64 = 0;
    // SAFETY: `raw_value` 是有效可写 `i64`，类型标志匹配 `kCFNumberSInt64Type`
    let ok = unsafe {
        CFNumberGetValue(
            value,
            CF_NUMBER_SINT64_TYPE,
            (&mut raw_value as *mut i64).cast::<c_void>(),
        )
    };
    if ok == 0 || raw_value < 0 {
        return None;
    }
    u64::try_from(raw_value).ok()
}

/// 持有一个 CoreFoundation 对象，离开作用域时释放
struct Owned(Option<RawRef>);

impl Owned {
    /// 空指针记成 None
    fn new(raw: RawRef) -> Self {
        Owned((!raw.is_null()).then_some(raw))
    }

    fn get(&self) -> Option<RawRef> {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(raw) = self.0 {
            // SAFETY: raw 是框架交给我们、由我们负责释放的对象
            unsafe { CFRelease(raw) };
        }
    }
}

// ── 刻录前介质状态校验与 Apple 命令行调用 ──

/// 判断介质类型是否为可快速擦除后再写的 RW / RE 介质（DVD+RW / DVD-RAM 支持直接覆写，不走 erase）
fn is_erasable_media(media: &str) -> bool {
    (media.contains("RW") || media.contains("RE")) && !is_overwritable_media(media)
}

/// 判断介质类型是否支持随机覆写（无需预先擦除）
fn is_overwritable_media(media: &str) -> bool {
    matches!(media, "DVD+RW" | "DVD+RW DL" | "DVD-RAM")
}

/// 在制作镜像或启动 `hdiutil burn` 前校验介质状态：
/// macOS 的 DiscRecording 框架（`hdiutil` / `drutil`）仅支持 DVD-DAO / BD-DAO，
/// 不具备导入原盘文件系统并合并续刻的接口；提前拦截可避免白做镜像或写入失败/遮蔽旧区段
pub(super) fn preflight_media(device: &BurnDevice, flags: &BurnFlags) -> Result<(), String> {
    let media_tag = if device.media.is_empty() {
        String::new()
    } else {
        format!("（{}）", device.media)
    };
    match device.status.as_str() {
        "no-media" => Err(
            "所选刻录机内未检测到光盘（可能未放入光盘或托盘未合上），请放好光盘后重试".to_string(),
        ),
        "appendable" if !flags.blank && !is_overwritable_media(&device.media) => {
            if is_erasable_media(&device.media) {
                Err(format!(
                    "当前光盘{media_tag}已有历史刻录区段，macOS 系统刻录框架（DiscRecording）不支持多区段续刻；如需重新刻录请加 --blank（或在界面勾选「先擦空再烧」），或更换空白光盘"
                ))
            } else {
                Err(format!(
                    "当前光盘{media_tag}已有历史刻录区段，macOS 系统刻录框架（DiscRecording）不支持多区段续刻（Windows 端通过 IMAPI2 原生支持）；请更换空白光盘后重试"
                ))
            }
        }
        "full" if !flags.blank && !is_overwritable_media(&device.media) => {
            if is_erasable_media(&device.media) {
                Err(format!(
                    "当前可擦写光盘{media_tag}已写满，如需重新写入请加 --blank（或在界面勾选「先擦空再烧」），或更换空白光盘"
                ))
            } else {
                Err(format!(
                    "当前光盘{media_tag}已封盘写满且不可擦除，请更换空白光盘后重试"
                ))
            }
        }
        _ => Ok(()),
    }
}

/// 把镜像写进光盘：先按需擦除，再 `hdiutil burn -puppetstrings`（缺省不封盘、烧完弹出）
pub(super) fn burn_image(job: &BurnJob<'_>, log: &Log) -> Result<(), String> {
    preflight_media(job.device, job.flags)?;
    if job.flags.blank {
        if is_overwritable_media(&job.device.media) {
            crate::contract::emit_log(
                log.as_ref(),
                format!(
                    "{} 支持直接整盘覆写，跳过独立擦除步骤，开刻后将从头覆盖并释放全部空间",
                    job.device.media
                ),
            );
        } else {
            erase(job.device, log)?;
        }
    }
    let mut command = Command::new("hdiutil");
    command
        .arg("burn")
        .arg(job.image_path)
        .arg("-puppetstrings");
    if job.flags.speed > 0 {
        command.arg("-speed").arg(job.flags.speed.to_string());
    }
    if job.flags.close {
        command.arg("-forceclose");
    }
    if job.flags.no_eject {
        command.arg("-noeject");
    }
    // 多刻录机共存时，哪怕选的是第 0 台也要显式传 IORegistry 路径，防止 hdiutil 擅自跳到另一台有空白盘的光驱
    if !job.device.selector.is_empty() {
        command.arg("-device").arg(&job.device.selector);
    } else if job.device.index > 0 {
        return Err(NO_DEVICE_PATH.to_string());
    }
    let output = run_hdiutil_logged(&mut command, log)?;
    if output.exit_code != 0 {
        return Err(format!("hdiutil 刻录失败: {}", failure_reason(&output)));
    }
    Ok(())
}

/// 擦除可擦写介质（快速擦除：一两分钟，让盘看起来是空的）。drutil 的 -drive 是 1 起的序号，
/// 排在框架的刻录机清单里的第几个——和这里枚举的顺序同源；多台刻录机共存时第 1 台也显式点名
fn erase(device: &BurnDevice, log: &Log) -> Result<(), String> {
    crate::contract::emit_log(log.as_ref(), "正在快速擦除可重写光盘…".to_string());
    let mut command = Command::new("drutil");
    command.arg("-drive").arg((device.index + 1).to_string());
    command.args(["erase", "quick"]);
    let output = run_logged(&mut command, log)?;
    if output.exit_code != 0 {
        let lines = output.tail_lines(3);
        let detail = if lines.is_empty() {
            format!("退出码 {}", output.exit_code)
        } else {
            lines.join("；")
        };
        return Err(format!("擦除失败（介质可能不可擦）: {detail}"));
    }
    Ok(())
}

/// 跟踪 `hdiutil burn -puppetstrings` 输出，把 `PERCENT:` / `MESSAGE:` 转成统一进度条日志
#[derive(Debug, Default)]
struct HdiutilProgressState {
    phase: String,
    last_percent: Option<f64>,
    last_emit_at: Option<Instant>,
}

impl HdiutilProgressState {
    /// 处理单行输出：返回 `Some(msg)` 时写入过程日志，`None` 表示节流跳过或无明确进度
    fn handle_line(&mut self, raw_line: &str, now: Instant) -> Option<String> {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(raw_message) = trimmed.strip_prefix(PUPPET_MESSAGE_PREFIX) {
            let phase = translate_hdiutil_phase(raw_message.trim());
            if phase.is_empty() || phase == self.phase {
                return None;
            }
            self.phase = phase.clone();
            return Some(format!("刻录阶段: {phase}"));
        }
        if let Some(raw_percent) = trimmed.strip_prefix(PUPPET_PERCENT_PREFIX) {
            let parsed = raw_percent.trim().parse::<f64>().ok()?;
            if !parsed.is_finite() || parsed < 0.0 {
                return None;
            }
            let percent = parsed.clamp(0.0, 100.0);
            let is_complete = percent >= 100.0;
            let should_emit = match (self.last_percent, self.last_emit_at) {
                (None, _) => true,
                (Some(prev), Some(last_at)) => {
                    if is_complete && prev < 100.0 {
                        true
                    } else {
                        (percent - prev).abs() >= PROGRESS_MIN_DELTA
                            && now.duration_since(last_at) >= PROGRESS_INTERVAL
                    }
                }
                (Some(_), None) => true,
            };
            if !should_emit {
                return None;
            }
            self.last_percent = Some(percent);
            self.last_emit_at = Some(now);
            let bar = render_progress_bar(percent / 100.0, PROGRESS_BAR_WIDTH);
            return if self.phase.is_empty() {
                Some(format!("刻录中 {bar} {percent:.1}%"))
            } else {
                Some(format!("刻录中 {bar} {percent:.1}% | {}", self.phase))
            };
        }
        Some(trimmed.to_string())
    }
}

/// 将 `hdiutil burn` 常见英文阶段名转成中文；未命中的原样保留
fn translate_hdiutil_phase(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("prepar") {
        "准备刻录数据".to_string()
    } else if lower.contains("eras") {
        "擦除光盘".to_string()
    } else if lower.contains("writ") || lower.contains("burn") {
        "写入光盘数据".to_string()
    } else if lower.contains("verif") {
        "校验刻录结果".to_string()
    } else if lower.contains("clos") || lower.contains("finish") || lower.contains("lead") {
        "封盘收尾".to_string()
    } else {
        raw.to_string()
    }
}

/// 跑 `hdiutil burn -puppetstrings`：命令行先记进过程日志，进度行按统一格式节流输出
fn run_hdiutil_logged(command: &mut Command, log: &Log) -> Result<RunOutput, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let arguments: Vec<String> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    crate::contract::emit_log(log.as_ref(), format!("{program} {}", arguments.join(" ")));
    let sink = Arc::clone(log);
    let progress = Arc::new(Mutex::new(HdiutilProgressState::default()));
    run_with_lines(command, &program, None, move |line| {
        let formatted = progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .handle_line(line, Instant::now());
        if let Some(message) = formatted {
            crate::contract::emit_log(sink.as_ref(), message);
        }
    })
}

/// 跑一个外部程序：命令行先记进过程日志，它的输出每读到一行就转发一行（带上时间戳）
fn run_logged(command: &mut Command, log: &Log) -> Result<RunOutput, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let arguments: Vec<String> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    crate::contract::emit_log(log.as_ref(), format!("{program} {}", arguments.join(" ")));
    let sink = Arc::clone(log);
    run_with_lines(command, &program, None, move |line| {
        crate::contract::emit_log(sink.as_ref(), line.to_string());
    })
}

/// 失败原因：先过滤 `-puppetstrings` 的 `PERCENT:` / `MESSAGE:` 协议行，
/// 非空行不超过 3 行就全要，多了只要末 3 行
fn failure_reason(output: &RunOutput) -> String {
    let combined = [output.stdout.as_slice(), output.stderr.as_slice()].concat();
    let lines: Vec<String> = String::from_utf8_lossy(&combined)
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with(PUPPET_PERCENT_PREFIX)
                && !line.starts_with(PUPPET_MESSAGE_PREFIX)
        })
        .map(str::to_string)
        .collect();
    let tail = if lines.len() <= 3 {
        lines
    } else {
        lines[lines.len() - 3..].to_vec()
    };
    if tail.is_empty() {
        format!("退出码 {}", output.exit_code)
    } else {
        tail.join("；")
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;

    /// C 里不透明的回调表结构（这里只取它的地址）
    #[repr(C)]
    struct CallBacks {
        _private: [u8; 0],
    }

    // 测试要自己造字典、造字符串才用得到的几个接口
    #[allow(non_snake_case)]
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: CallBacks;
        static kCFTypeDictionaryValueCallBacks: CallBacks;
        fn CFDictionaryCreate(
            allocator: RawRef,
            keys: *const RawRef,
            values: *const RawRef,
            count: c_long,
            key_callbacks: *const CallBacks,
            value_callbacks: *const CallBacks,
        ) -> RawRef;
        fn CFStringCreateWithCString(
            allocator: RawRef,
            text: *const c_char,
            encoding: u32,
        ) -> RawRef;
        fn CFNumberCreate(
            allocator: RawRef,
            number_type: c_long,
            value_ptr: *const c_void,
        ) -> RawRef;
    }

    fn new_number(value: i64) -> RawRef {
        // SAFETY: `value` 在栈上有效，类型标志匹配 `kCFNumberSInt64Type`
        unsafe {
            CFNumberCreate(
                std::ptr::null(),
                CF_NUMBER_SINT64_TYPE,
                (&value as *const i64).cast::<c_void>(),
            )
        }
    }

    /// 测试用的 CFString（调用方负责释放）。先拷成 CString：字面量不保证以 NUL 结尾——
    /// 编译器会把相邻的字面量首尾相接，直接拿指针给 C 会一路读进下一个字面量里
    fn new_string(text: &str) -> RawRef {
        let text = CString::new(text).expect("测试文本里没有 NUL");
        // SAFETY: CString 以 NUL 结尾
        unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8_ENCODING) }
    }

    /// 测试用的字典（键是框架的字符串常量，值是任意 CoreFoundation 对象）
    fn new_dictionary(pairs: &[(RawRef, RawRef)]) -> RawRef {
        let keys: Vec<RawRef> = pairs.iter().map(|(key, _)| *key).collect();
        let values: Vec<RawRef> = pairs.iter().map(|(_, value)| *value).collect();
        // SAFETY: 两个数组等长，元素个数如实传入
        unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                pairs.len() as c_long,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        }
    }

    /// 有介质的一台：厂商 / 型号 / IORegistry 路径来自设备信息，介质类型 / 状态 / 设备节点来自状态字典
    #[test]
    fn dictionaries_become_a_device_row() {
        let vendor = Owned::new(new_string("HL-DT-ST"));
        let product = Owned::new(new_string("BDDVDRW GGC-H20L"));
        let io_path = Owned::new(new_string(
            "IOService:/AppleACPIPlatformExpert/PCI0/SATA/PRT0",
        ));
        let info = Owned::new(new_dictionary(&[
            (key!(DRDeviceVendorNameKey), vendor.get().unwrap()),
            (key!(DRDeviceProductNameKey), product.get().unwrap()),
            (key!(DRDeviceIORegistryEntryPathKey), io_path.get().unwrap()),
        ]));
        let bsd = Owned::new(new_string("disk2"));
        let kind = Owned::new(new_string("DRDeviceMediaTypeDVDPlusRW"));
        let free_blocks = Owned::new(new_number(2_295_104));
        let used_blocks = Owned::new(new_number(0));
        let media_info = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaBSDNameKey), bsd.get().unwrap()),
            (key!(DRDeviceMediaIsBlankKey), unsafe { kCFBooleanTrue }),
            (key!(DRDeviceMediaIsAppendableKey), unsafe {
                kCFBooleanTrue
            }),
            (key!(DRDeviceMediaBlocksFreeKey), free_blocks.get().unwrap()),
            (key!(DRDeviceMediaBlocksUsedKey), used_blocks.get().unwrap()),
            (key!(DRDeviceMediaTypeKey), kind.get().unwrap()),
        ]));
        let present = Owned::new(new_string("DRDeviceMediaStateMediaPresent"));
        let status = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaStateKey), present.get().unwrap()),
            (key!(DRDeviceMediaInfoKey), media_info.get().unwrap()),
        ]));

        let row = device_row(3, info.get(), status.get());
        assert_eq!(row.index, 3);
        assert_eq!(row.vendor, "HL-DT-ST");
        assert_eq!(row.product, "BDDVDRW GGC-H20L");
        assert_eq!(row.path, "/dev/disk2");
        assert_eq!(row.media, "DVD+RW");
        assert_eq!(row.status, "blank");
        assert_eq!(row.total_bytes, Some(2_295_104 * DISC_SECTOR_BYTES));
        assert_eq!(row.used_bytes, Some(0));
        assert_eq!(row.free_bytes, Some(2_295_104 * DISC_SECTOR_BYTES));
        assert_eq!(
            row.selector,
            "IOService:/AppleACPIPlatformExpert/PCI0/SATA/PRT0"
        );

        // appendable 盘：物理已用与剩余块数各自换算，总容量为两者之和
        let used_append = Owned::new(new_number(67_376));
        let free_append = Owned::new(new_number(2_189_504));
        let append_media_info = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaIsBlankKey), unsafe { kCFBooleanFalse }),
            (key!(DRDeviceMediaIsAppendableKey), unsafe {
                kCFBooleanTrue
            }),
            (key!(DRDeviceMediaBlocksUsedKey), used_append.get().unwrap()),
            (key!(DRDeviceMediaBlocksFreeKey), free_append.get().unwrap()),
        ]));
        assert_eq!(
            media_capacity("appendable", append_media_info.get()),
            (
                Some((67_376 + 2_189_504) * DISC_SECTOR_BYTES),
                Some(67_376 * DISC_SECTOR_BYTES),
                Some(2_189_504 * DISC_SECTOR_BYTES),
            )
        );
        assert_eq!(
            media_capacity("no-media", append_media_info.get()),
            (None, None, None)
        );
    }

    /// 状态字典的几种样子：没介质、可追加、已写满、正在换盘
    #[test]
    fn media_status_covers_every_state() {
        let present = Owned::new(new_string("DRDeviceMediaStateMediaPresent"));
        let none = Owned::new(new_string("DRDeviceMediaStateNone"));
        let transition = Owned::new(new_string("DRDeviceMediaStateInTransition"));

        let no_media = Owned::new(new_dictionary(&[(
            key!(DRDeviceMediaStateKey),
            none.get().unwrap(),
        )]));
        assert_eq!(media_status(no_media.get(), None), "no-media");

        let switching = Owned::new(new_dictionary(&[(
            key!(DRDeviceMediaStateKey),
            transition.get().unwrap(),
        )]));
        assert_eq!(media_status(switching.get(), None), "no-media");
        assert_eq!(media_status(None, None), "no-media");

        let info = Owned::new(new_dictionary(&[]));
        let with_media = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaStateKey), present.get().unwrap()),
            (key!(DRDeviceMediaInfoKey), info.get().unwrap()),
        ]));
        assert_eq!(media_status(with_media.get(), info.get()), "full");

        let blank = Owned::new(new_dictionary(&[(key!(DRDeviceMediaIsBlankKey), unsafe {
            kCFBooleanTrue
        })]));
        assert_eq!(media_status(with_media.get(), blank.get()), "blank");

        let appendable = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaIsBlankKey), unsafe { kCFBooleanFalse }),
            (key!(DRDeviceMediaIsAppendableKey), unsafe {
                kCFBooleanTrue
            }),
        ]));
        assert_eq!(
            media_status(with_media.get(), appendable.get()),
            "appendable"
        );

        // 状态字典里有介质、但没给介质信息：按有介质算
        let present_only = Owned::new(new_dictionary(&[(
            key!(DRDeviceMediaStateKey),
            present.get().unwrap(),
        )]));
        assert_eq!(media_status(present_only.get(), None), "no-media");
    }

    /// 介质类型：认识的常量名给人话，不认识的去掉前缀
    #[test]
    fn media_type_names() {
        assert_eq!(media_type_name("DRDeviceMediaTypeCDR"), "CD-R");
        assert_eq!(media_type_name("DRDeviceMediaTypeBDRE"), "BD-RE");
        assert_eq!(
            media_type_name("DRDeviceMediaTypeHolographic"),
            "Holographic"
        );
        assert_eq!(media_type_name("DVD-R"), "DVD-R");
    }

    /// 介质状态前置校验：无盘、已满、macOS 不支持的非空续刻都在制镜前提前拦截
    #[test]
    fn preflight_blocks_unwritable_and_appendable_discs() {
        let make_device = |media: &str, status: &str| BurnDevice {
            index: 0,
            path: "/dev/disk13".to_string(),
            vendor: "lenovo".to_string(),
            product: "UltraslimDVD".to_string(),
            media: media.to_string(),
            status: status.to_string(),
            total_bytes: None,
            used_bytes: None,
            free_bytes: None,
            selector: "IOService:/fake".to_string(),
        };

        assert!(preflight_media(&make_device("DVD-R", "blank"), &BurnFlags::default()).is_ok());

        let no_media_err =
            preflight_media(&make_device("", "no-media"), &BurnFlags::default()).unwrap_err();
        assert!(no_media_err.contains("未检测到光盘"), "{no_media_err}");

        let append_dvdr_err =
            preflight_media(&make_device("DVD-R", "appendable"), &BurnFlags::default())
                .unwrap_err();
        assert!(
            append_dvdr_err.contains("不支持多区段续刻") && append_dvdr_err.contains("空白光盘"),
            "{append_dvdr_err}"
        );

        let append_dvdrw_err =
            preflight_media(&make_device("DVD-RW", "appendable"), &BurnFlags::default())
                .unwrap_err();
        assert!(append_dvdrw_err.contains("--blank"), "{append_dvdrw_err}");

        let blank_flags = BurnFlags {
            blank: true,
            ..Default::default()
        };
        assert!(preflight_media(&make_device("DVD-RW", "appendable"), &blank_flags).is_ok());
        assert!(preflight_media(&make_device("DVD-RW", "full"), &blank_flags).is_ok());
        assert!(preflight_media(&make_device("DVD+RW", "full"), &BurnFlags::default()).is_ok());

        let full_dvdr_err =
            preflight_media(&make_device("DVD-R", "full"), &BurnFlags::default()).unwrap_err();
        assert!(full_dvdr_err.contains("已封盘写满"), "{full_dvdr_err}");
    }

    /// `hdiutil -puppetstrings` 进度解析与失败原因过滤
    #[test]
    fn hdiutil_puppetstrings_progress_and_error_filter() {
        let mut tracker = HdiutilProgressState::default();
        let start = Instant::now();

        assert_eq!(
            tracker.handle_line("MESSAGE:Writing track", start),
            Some("刻录阶段: 写入光盘数据".to_string())
        );
        assert_eq!(tracker.handle_line("PERCENT:-1.000000", start), None);

        let first = tracker
            .handle_line("PERCENT:12.500000", start)
            .expect("首条有效百分比应发出");
        assert!(
            first.starts_with("刻录中 ") && first.contains("12.5% | 写入光盘数据"),
            "{first}"
        );

        // 节流间隔内不重复发出
        assert_eq!(
            tracker.handle_line("PERCENT:15.000000", start + Duration::from_millis(500)),
            None
        );
        let next = tracker
            .handle_line("PERCENT:50.000000", start + PROGRESS_INTERVAL)
            .expect("超过节流间隔后应发出");
        assert!(next.contains("50.0% | 写入光盘数据"), "{next}");

        // 100% 立即发出不受节流阻塞
        let done = tracker
            .handle_line(
                "PERCENT:100.000000",
                start + PROGRESS_INTERVAL + Duration::from_millis(100),
            )
            .expect("完成 100% 应立即发出");
        assert!(done.contains("100.0%"), "{done}");

        // 失败原因应过滤掉 PERCENT: / MESSAGE: 行
        let output = RunOutput {
            exit_code: 1,
            stdout: b"MESSAGE:Preparing\nPERCENT:-1.000000\nPERCENT:0.000000\n".to_vec(),
            stderr: b"hdiutil: burn failed - The disc is not blank.\n".to_vec(),
        };
        assert_eq!(
            failure_reason(&output),
            "hdiutil: burn failed - The disc is not blank."
        );
    }
}
