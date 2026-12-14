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
use std::process::Command;
use std::sync::Arc;

use super::{BurnDevice, BurnJob, Log};
use crate::process::{RunOutput, run_with_lines};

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
    BurnDevice {
        index,
        path: string_value(dictionary_value(status, key!(DRDeviceMediaBSDNameKey)))
            .map(|name| format!("/dev/{name}"))
            .unwrap_or_default(),
        vendor: string_value(dictionary_value(info, key!(DRDeviceVendorNameKey)))
            .unwrap_or_default(),
        product: string_value(dictionary_value(info, key!(DRDeviceProductNameKey)))
            .unwrap_or_default(),
        media: string_value(dictionary_value(media_info, key!(DRDeviceMediaTypeKey)))
            .map(|raw| media_type_name(&raw))
            .unwrap_or_default(),
        status: media_status(status, media_info).to_string(),
        selector: string_value(dictionary_value(info, key!(DRDeviceIORegistryEntryPathKey)))
            .unwrap_or_default(),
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

// ── 刻录 / 擦除：Apple 自己的命令行 ──

/// 把镜像写进光盘：先按需擦除，再 hdiutil burn（缺省不封盘、烧完弹出）
pub(super) fn burn_image(job: &BurnJob<'_>, log: &Log) -> Result<(), String> {
    if job.flags.blank {
        erase(job.device, log)?;
    }
    let mut command = Command::new("hdiutil");
    command.arg("burn").arg(job.image_path);
    if job.flags.speed > 0 {
        command.arg("-speed").arg(job.flags.speed.to_string());
    }
    if job.flags.close {
        command.arg("-forceclose");
    }
    if job.flags.no_eject {
        command.arg("-noeject");
    }
    // --device 0 是系统的默认刻录机，hdiutil 自己挑；点名别的刻录机要它的 IORegistry 路径
    if job.device.index > 0 {
        if job.device.selector.is_empty() {
            return Err(NO_DEVICE_PATH.to_string());
        }
        command.arg("-device").arg(&job.device.selector);
    }
    let output = run_logged(&mut command, log)?;
    if output.exit_code != 0 {
        return Err(format!("hdiutil 刻录失败: {}", failure_reason(&output)));
    }
    Ok(())
}

/// 擦除可擦写介质（快速擦除：一两分钟，让盘看起来是空的）。drutil 的 -drive 是 1 起的序号，
/// 排在框架的刻录机清单里的第几个——和这里枚举的顺序同源
fn erase(device: &BurnDevice, log: &Log) -> Result<(), String> {
    let mut command = Command::new("drutil");
    if device.index > 0 {
        command.arg("-drive").arg((device.index + 1).to_string());
    }
    command.args(["erase", "quick"]);
    let output = run_logged(&mut command, log)?;
    if output.exit_code != 0 {
        return Err(format!(
            "擦除失败（介质可能不可擦）: {}",
            failure_reason(&output)
        ));
    }
    Ok(())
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

/// 失败原因：输出里的非空行不超过 3 行就全要（hdiutil 头一行是原因、末一行是结论），多了只要末 3 行
fn failure_reason(output: &RunOutput) -> String {
    let lines = output.tail_lines(3);
    if lines.is_empty() {
        format!("退出码 {}", output.exit_code)
    } else {
        lines.join("；")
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
        let blank = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaIsBlankKey), unsafe { kCFBooleanTrue }),
            (key!(DRDeviceMediaIsAppendableKey), unsafe {
                kCFBooleanTrue
            }),
            (key!(DRDeviceMediaTypeKey), kind.get().unwrap()),
        ]));
        let present = Owned::new(new_string("DRDeviceMediaStateMediaPresent"));
        let status = Owned::new(new_dictionary(&[
            (key!(DRDeviceMediaStateKey), present.get().unwrap()),
            (key!(DRDeviceMediaBSDNameKey), bsd.get().unwrap()),
            (key!(DRDeviceMediaInfoKey), blank.get().unwrap()),
        ]));

        let row = device_row(3, info.get(), status.get());
        assert_eq!(row.index, 3);
        assert_eq!(row.vendor, "HL-DT-ST");
        assert_eq!(row.product, "BDDVDRW GGC-H20L");
        assert_eq!(row.path, "/dev/disk2");
        assert_eq!(row.media, "DVD+RW");
        assert_eq!(row.status, "blank");
        assert_eq!(
            row.selector,
            "IOService:/AppleACPIPlatformExpert/PCI0/SATA/PRT0"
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
}
