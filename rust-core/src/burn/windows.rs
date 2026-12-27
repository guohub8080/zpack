//! Windows 的刻录引擎：系统内置的 IMAPI2（`IDiscMaster2` / `IDiscRecorder2` / `IDiscFormat2Data` /
//! `IDiscFormat2Erase` / `IFileSystemImage`）。
//!
//! - 零外部动态库依赖：全部直调 Windows 自带的 COM 组件（`imapi2.dll` / `imapi2fs.dll`），无需管理员权限
//! - **空白盘 / `--blank` / 现成镜像**：复用跨平台的纯 Rust [`super::master`] 生成 ISO9660 + Joliet +
//!   Rock Ridge（超 4 GiB 自动 ISO + UDF 桥），通过 `SHCreateStreamOnFileEx` 直接流式喂给
//!   `IDiscFormat2Data::Write`
//! - **可追加光盘（多区段续刻）**：用 `MsftFileSystemImage` 接管 `IDiscFormat2Data::MultisessionInterfaces`，
//!   调用 `ImportFileSystem()` 保留光盘上已有区段的文件，再把本次新增文件 / 目录挂进去流式写入，不丢失旧数据
//! - **实时进度与取消**：挂接 `DDiscFormat2DataEvents` / `DDiscFormat2EraseEvents` COM 回调，把扇区进度按
//!   GUI 进度解析契约写入过程日志，并在收到取消信号时调 `IDiscFormat2Data::CancelWrite` 安全中止

use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    DISP_E_MEMBERNOTFOUND, E_NOTIMPL, RPC_E_CHANGED_MODE, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::Storage::Imapi::{
    DDiscFormat2DataEvents, DDiscFormat2DataEvents_Impl, DDiscFormat2EraseEvents,
    DDiscFormat2EraseEvents_Impl, DISPID_DDISCFORMAT2DATAEVENTS_UPDATE,
    DISPID_IDISCFORMAT2ERASEEVENTS_UPDATE, FsiFileSystemISO9660, FsiFileSystemJoliet,
    FsiFileSystemNone, FsiFileSystemUDF, FsiFileSystems, IDiscFormat2Data,
    IDiscFormat2DataEventArgs, IDiscFormat2Erase, IDiscMaster2, IDiscRecorder2, IFileSystemImage,
    IFsiDirectoryItem, IMAPI_FORMAT2_DATA_MEDIA_STATE, IMAPI_FORMAT2_DATA_MEDIA_STATE_APPENDABLE,
    IMAPI_FORMAT2_DATA_MEDIA_STATE_BLANK, IMAPI_FORMAT2_DATA_MEDIA_STATE_DAMAGED,
    IMAPI_FORMAT2_DATA_MEDIA_STATE_ERASE_REQUIRED, IMAPI_FORMAT2_DATA_MEDIA_STATE_FINALIZED,
    IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY,
    IMAPI_FORMAT2_DATA_MEDIA_STATE_UNSUPPORTED_MEDIA,
    IMAPI_FORMAT2_DATA_MEDIA_STATE_WRITE_PROTECTED, IMAPI_FORMAT2_DATA_WRITE_ACTION,
    IMAPI_FORMAT2_DATA_WRITE_ACTION_CALIBRATING_POWER, IMAPI_FORMAT2_DATA_WRITE_ACTION_COMPLETED,
    IMAPI_FORMAT2_DATA_WRITE_ACTION_FINALIZATION, IMAPI_FORMAT2_DATA_WRITE_ACTION_FORMATTING_MEDIA,
    IMAPI_FORMAT2_DATA_WRITE_ACTION_INITIALIZING_HARDWARE,
    IMAPI_FORMAT2_DATA_WRITE_ACTION_VALIDATING_MEDIA, IMAPI_FORMAT2_DATA_WRITE_ACTION_VERIFYING,
    IMAPI_FORMAT2_DATA_WRITE_ACTION_WRITING_DATA, IMAPI_MEDIA_PHYSICAL_TYPE, IMAPI_MEDIA_TYPE_BDR,
    IMAPI_MEDIA_TYPE_BDRE, IMAPI_MEDIA_TYPE_BDROM, IMAPI_MEDIA_TYPE_CDR, IMAPI_MEDIA_TYPE_CDROM,
    IMAPI_MEDIA_TYPE_CDRW, IMAPI_MEDIA_TYPE_DISK, IMAPI_MEDIA_TYPE_DVDDASHR,
    IMAPI_MEDIA_TYPE_DVDDASHR_DUALLAYER, IMAPI_MEDIA_TYPE_DVDDASHRW, IMAPI_MEDIA_TYPE_DVDPLUSR,
    IMAPI_MEDIA_TYPE_DVDPLUSR_DUALLAYER, IMAPI_MEDIA_TYPE_DVDPLUSRW,
    IMAPI_MEDIA_TYPE_DVDPLUSRW_DUALLAYER, IMAPI_MEDIA_TYPE_DVDRAM, IMAPI_MEDIA_TYPE_DVDROM,
    IMAPI_MEDIA_TYPE_HDDVDR, IMAPI_MEDIA_TYPE_HDDVDRAM, IMAPI_MEDIA_TYPE_HDDVDROM,
    IMAPI_MEDIA_TYPE_UNKNOWN, IMAPI_SECTOR_SIZE, IMAPI_SECTORS_PER_SECOND_AT_1X_BD,
    IMAPI_SECTORS_PER_SECOND_AT_1X_CD, IMAPI_SECTORS_PER_SECOND_AT_1X_DVD,
    IMAPI_SECTORS_PER_SECOND_AT_1X_HD_DVD, MsftDiscFormat2Data, MsftDiscFormat2Erase,
    MsftDiscMaster2, MsftDiscRecorder2, MsftFileSystemImage,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO, IConnectionPoint, IConnectionPointContainer, IDispatch,
    IDispatch_Impl, IStream, ITypeInfo, SAFEARRAY, STGM_READ, STGM_SHARE_DENY_WRITE,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayGetVartype, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_BSTR, VT_BYREF, VT_DISPATCH, VT_I2, VT_I4, VT_INT, VT_UI4, VT_UINT,
    VT_UNKNOWN, VT_VARIANT,
};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use windows::core::{BSTR, GUID, HRESULT, IUnknown, Interface, PCWSTR, implement};

use super::{
    AppendJob, BurnConflictPolicy, BurnDevice, BurnFlags, BurnJob, BurnMode, BurnOutcome, Log,
};
use crate::archive::cancel;
use crate::archive::common::{format_bytes, format_duration_secs, render_progress_bar};
use crate::contract::help::APP_NAME;

/// 进度日志最小发送间隔（避免 IMAPI2 高频事件刷屏，同时保证 GUI 进度条流畅刷新）
const PROGRESS_INTERVAL: Duration = Duration::from_secs(2);

/// 进度条字符宽度（与归档、镜像制作保持一致）
const PROGRESS_BAR_WIDTH: usize = 30;

/// 临时目录权限位（Windows 上忽略，仅满足 `gopath::mkdir_all` 签名）
const TEMP_DIR_MODE: u32 = 0o755;

/// 倍速匹配允许的向上容差比例（光驱标称 4x=2705 与 4*680=2720 存在 ~1% 舍入差）
const SPEED_TOLERANCE_NUMERATOR: u64 = 105;

/// 倍速匹配容差分母
const SPEED_TOLERANCE_DENOMINATOR: u64 = 100;

/// ISO9660 / Joliet 单文件大小上限（32 位长度字段，4 GiB − 1）
const ISO_SINGLE_FILE_LIMIT: u64 = u32::MAX as u64;

// ── Windows SDK `imapi2error.h` 与 `imapi2fserror.h` 的官方 HRESULT 常量 ──

/// IMAPI2：用户取消了写入
const E_IMAPI_REQUEST_CANCELLED: HRESULT = HRESULT(0xC0AA_0002_u32 as i32);

/// IMAPI2：光驱中没有放入光盘
const E_IMAPI_RECORDER_MEDIA_NO_MEDIA: HRESULT = HRESULT(0xC0AA_0202_u32 as i32);

/// IMAPI2：介质与光驱不兼容
const E_IMAPI_RECORDER_MEDIA_INCOMPATIBLE: HRESULT = HRESULT(0xC0AA_0203_u32 as i32);

/// IMAPI2：光盘放反或无法识别
const E_IMAPI_RECORDER_MEDIA_UPSIDE_DOWN: HRESULT = HRESULT(0xC0AA_0204_u32 as i32);

/// IMAPI2：光盘正在识别 / 就绪中
const E_IMAPI_RECORDER_MEDIA_BECOMING_READY: HRESULT = HRESULT(0xC0AA_0205_u32 as i32);

/// IMAPI2：光盘正在格式化
const E_IMAPI_RECORDER_MEDIA_FORMAT_IN_PROGRESS: HRESULT = HRESULT(0xC0AA_0206_u32 as i32);

/// IMAPI2：光驱正忙
const E_IMAPI_RECORDER_MEDIA_BUSY: HRESULT = HRESULT(0xC0AA_0207_u32 as i32);

/// IMAPI2：介质写保护
const E_IMAPI_RECORDER_MEDIA_WRITE_PROTECTED: HRESULT = HRESULT(0xC0AA_0209_u32 as i32);

/// IMAPI2：光驱被其他程序独占锁定
const E_IMAPI_RECORDER_LOCKED: HRESULT = HRESULT(0xC0AA_0210_u32 as i32);

/// IMAPI2：缓存欠载 / 数据流中断
const E_IMAPI_LOSS_OF_STREAMING: HRESULT = HRESULT(0xC0AA_0300_u32 as i32);

/// IMAPI2：当前介质状态不允许写入
const E_IMAPI_DF2DATA_INVALID_MEDIA_STATE: HRESULT = HRESULT(0xC0AA_0402_u32 as i32);

/// IMAPI2：数据流超过光盘剩余容量
const E_IMAPI_DF2DATA_STREAM_TOO_LARGE: HRESULT = HRESULT(0xC0AA_0404_u32 as i32);

/// IMAPI2：介质不是空白盘
const E_IMAPI_DF2DATA_MEDIA_NOT_BLANK: HRESULT = HRESULT(0xC0AA_0405_u32 as i32);

/// IMAPI2：当前介质不支持数据刻录
const E_IMAPI_DF2DATA_MEDIA_NOT_SUPPORTED: HRESULT = HRESULT(0xC0AA_0406_u32 as i32);

/// IMAPI2：当前光驱不支持数据刻录
const E_IMAPI_DF2DATA_RECORDER_NOT_SUPPORTED: HRESULT = HRESULT(0xC0AA_0407_u32 as i32);

/// IMAPI2：介质不可擦除
const E_IMAPI_ERASE_MEDIA_NOT_ERASABLE: HRESULT = HRESULT(0x80AA_0904_u32 as i32);

/// IMAPI2：介质不支持擦除
const E_IMAPI_ERASE_MEDIA_NOT_SUPPORTED: HRESULT = HRESULT(0xC0AA_0909_u32 as i32);

/// IMAPI2FS：重名条目
const IMAPI_E_DUP_NAME: HRESULT = HRESULT(0xC0AA_B112_u32 as i32);

/// IMAPI2FS：超过文件系统镜像体积上限
const IMAPI_E_IMAGE_SIZE_LIMIT: HRESULT = HRESULT(0xC0AA_B120_u32 as i32);

/// IMAPI2FS：镜像体积超过光盘剩余块数
const IMAPI_E_IMAGE_TOO_BIG: HRESULT = HRESULT(0xC0AA_B121_u32 as i32);

/// IMAPI2FS：文件数据超过目标容量
const IMAPI_E_DATA_TOO_BIG: HRESULT = HRESULT(0xC0AA_B132_u32 as i32);

/// IMAPI2FS：前一个区段的文件系统不兼容
const IMAPI_E_INCOMPATIBLE_PREVIOUS_SESSION: HRESULT = HRESULT(0xC0AA_B133_u32 as i32);

/// IMAPI2FS：暂存工作目录磁盘空间不足
const IMAPI_E_WORKING_DIRECTORY_SPACE: HRESULT = HRESULT(0xC0AA_B141_u32 as i32);

// ── RAII 守卫 ──

/// COM 初始化守卫：确保本线程可调 IMAPI2，离开作用域按需 `CoUninitialize`
struct ComGuard {
    should_uninitialize: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: 在当前线程初始化 MTA COM 环境，标准 Win32 调用
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // 线程已以 STA 初始化，COM 照常可用，不能配对反初始化
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(format!(
                "初始化 Windows COM 环境失败: 0x{:08X}",
                hr.0 as u32
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: 与 `CoInitializeEx` 成功返回严格配对
            unsafe { CoUninitialize() };
        }
    }
}

/// 持有 COM 返回的 `SAFEARRAY`，离开作用域自动销毁
struct SafeArrayGuard {
    raw: *mut SAFEARRAY,
}

impl SafeArrayGuard {
    fn new(raw: *mut SAFEARRAY) -> Self {
        Self { raw }
    }

    fn as_ptr(&self) -> *const SAFEARRAY {
        self.raw
    }
}

impl Drop for SafeArrayGuard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `raw` 由 IMAPI2 COM 接口分配并移交调用方释放
            let _ = unsafe { SafeArrayDestroy(self.raw) };
        }
    }
}

/// 光驱独占访问与 MCN（介质变更通知）守卫：刻录 / 擦除期间锁住设备，离开作用域无条件释放
struct RecorderLock {
    recorder: IDiscRecorder2,
    mcn_disabled: bool,
}

impl RecorderLock {
    fn acquire(recorder: &IDiscRecorder2) -> Result<Self, String> {
        let client_name = BSTR::from(APP_NAME);
        // SAFETY: `recorder` 已初始化，`client_name` 是合法 BSTR
        if let Err(err) = unsafe { recorder.AcquireExclusiveAccess(VARIANT_FALSE, &client_name) } {
            if err.code() == E_IMAPI_RECORDER_LOCKED {
                // SAFETY: 读取当前占用者名称用于报错
                let owner = unsafe { recorder.ExclusiveAccessOwner() }
                    .map(|name| name.to_string().trim().to_string())
                    .unwrap_or_default();
                if !owner.is_empty() {
                    return Err(format!("刻录机正被其他程序占用（{owner}），请关闭后再试"));
                }
            }
            return Err(format_imapi_error("获取刻录机独占权限失败", &err));
        }
        // SAFETY: 禁用自动播放 / 介质变更通知，防止资源管理器在刻录途中抢占光驱
        let mcn_disabled = unsafe { recorder.DisableMcn() }.is_ok();
        Ok(Self {
            recorder: recorder.clone(),
            mcn_disabled,
        })
    }
}

impl Drop for RecorderLock {
    fn drop(&mut self) {
        if self.mcn_disabled {
            // SAFETY: 恢复之前关闭的 MCN
            let _ = unsafe { self.recorder.EnableMcn() };
        }
        // SAFETY: 释放之前获取的独占锁
        let _ = unsafe { self.recorder.ReleaseExclusiveAccess() };
    }
}

/// COM 事件连接点守卫：离开作用域自动 `Unadvise`
struct ConnectionGuard {
    connection_point: IConnectionPoint,
    cookie: u32,
}

impl ConnectionGuard {
    fn advise(source: &IUnknown, event_iid: &GUID, sink: &IUnknown) -> Result<Self, String> {
        let container: IConnectionPointContainer = source
            .cast()
            .map_err(|err| format_imapi_error("查询事件连接点容器失败", &err))?;
        // SAFETY: `event_iid` 是合法的 IMAPI2 事件接口 IID
        let connection_point = unsafe { container.FindConnectionPoint(event_iid) }
            .map_err(|err| format_imapi_error("查找事件连接点失败", &err))?;
        // SAFETY: `sink` 实现了对应 COM 事件接口，生命周期长于本次调用
        let cookie = unsafe { connection_point.Advise(sink) }
            .map_err(|err| format_imapi_error("注册刻录进度回调失败", &err))?;
        Ok(Self {
            connection_point,
            cookie,
        })
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        // SAFETY: 与 `Advise` 返回的 cookie 配对解绑
        let _ = unsafe { self.connection_point.Unadvise(self.cookie) };
    }
}

// ── 枚举刻录机 ──

/// 枚举本机所有支持数据刻录的光驱及其当前光盘状态（自动跳过只读虚拟光驱）
pub(super) fn list_devices() -> Result<Vec<BurnDevice>, String> {
    let _com = ComGuard::init()?;
    // SAFETY: 实例化系统内置的 `MsftDiscMaster2` COM 对象
    let disc_master: IDiscMaster2 = unsafe { CoCreateInstance(&MsftDiscMaster2, None, CLSCTX_ALL) }
        .map_err(|err| format_imapi_error("初始化 Windows IMAPI2 光驱管理器失败", &err))?;

    // SAFETY: 查询本机是否存在可用的光盘刻录环境
    let supported = unsafe { disc_master.IsSupportedEnvironment() }.unwrap_or(VARIANT_FALSE);
    if supported == VARIANT_FALSE {
        return Ok(Vec::new());
    }

    // SAFETY: 读取检测到的光驱数量
    let total_count = unsafe { disc_master.Count() }
        .map_err(|err| format_imapi_error("读取刻录机数量失败", &err))?;

    let mut devices = Vec::new();
    for raw_idx in 0..total_count {
        // SAFETY: `raw_idx` 在 `0..total_count` 范围内
        let Ok(unique_id) = (unsafe { disc_master.get_Item(raw_idx) }) else {
            continue;
        };
        let Ok(recorder) = open_recorder(&unique_id) else {
            continue;
        };

        // 跳过不能刻录的纯只读光驱（例如 Windows 挂载 ISO 产生的虚拟 DVD-ROM）
        let data_writer: IDiscFormat2Data =
            // SAFETY: 实例化 `MsftDiscFormat2Data` 用于探测刻录支持与介质状态
            match unsafe { CoCreateInstance(&MsftDiscFormat2Data, None, CLSCTX_ALL) } {
                Ok(writer) => writer,
                Err(_) => continue,
            };
        // SAFETY: 查询此光驱是否支持数据刻录
        let recorder_supported =
            unsafe { data_writer.IsRecorderSupported(&recorder) }.unwrap_or(VARIANT_FALSE);
        if recorder_supported == VARIANT_FALSE {
            continue;
        }

        // SAFETY: 读取光驱基本元数据
        let vendor = unsafe { recorder.VendorId() }
            .map(|text| text.to_string().trim().to_string())
            .unwrap_or_default();
        let product = unsafe { recorder.ProductId() }
            .map(|text| text.to_string().trim().to_string())
            .unwrap_or_default();
        let path = first_volume_path(&recorder);

        let (media, status, total_bytes, used_bytes, free_bytes) =
            probe_media(&data_writer, &recorder);
        devices.push(BurnDevice {
            index: devices.len(),
            path,
            vendor,
            product,
            media,
            status: status.to_string(),
            total_bytes,
            used_bytes,
            free_bytes,
            selector: unique_id.to_string(),
        });
    }
    Ok(devices)
}

/// 按 IMAPI2 UniqueId 打开并初始化光驱对象
fn open_recorder(unique_id: &BSTR) -> Result<IDiscRecorder2, String> {
    // SAFETY: 实例化系统内置的 `MsftDiscRecorder2`
    let recorder: IDiscRecorder2 =
        unsafe { CoCreateInstance(&MsftDiscRecorder2, None, CLSCTX_ALL) }
            .map_err(|err| format_imapi_error("创建刻录机对象失败", &err))?;
    // SAFETY: 用 `unique_id` 绑定到具体物理光驱
    unsafe { recorder.InitializeDiscRecorder(unique_id) }
        .map_err(|err| format_imapi_error("初始化刻录机失败", &err))?;
    Ok(recorder)
}

/// 探测当前放入光盘的介质类型、状态（`blank` / `appendable` / `full` / `no-media`）与物理容量（字节）
fn probe_media(
    data_writer: &IDiscFormat2Data,
    recorder: &IDiscRecorder2,
) -> (String, &'static str, Option<u64>, Option<u64>, Option<u64>) {
    // SAFETY: 绑定待探测的光驱
    if unsafe { data_writer.SetRecorder(recorder) }.is_err() {
        return (String::new(), "no-media", None, None, None);
    }

    // SAFETY: 查询物理介质类型；无盘或识别中会返回对应 HRESULT
    let media_type = match unsafe { data_writer.CurrentPhysicalMediaType() } {
        Ok(kind) if kind != IMAPI_MEDIA_TYPE_UNKNOWN => kind,
        Ok(_) => return (String::new(), "no-media", None, None, None),
        Err(err) if is_no_media_hresult(err.code()) => {
            return (String::new(), "no-media", None, None, None);
        }
        Err(_) => return (String::new(), "no-media", None, None, None),
    };

    let media_label = media_type_name(media_type).to_string();

    // SAFETY: 读取当前介质状态位与空白标志
    let status = match unsafe { data_writer.CurrentMediaStatus() } {
        Ok(state) => {
            let physically_blank = unsafe { data_writer.MediaPhysicallyBlank() }
                .unwrap_or(VARIANT_FALSE)
                != VARIANT_FALSE;
            let heuristically_blank = unsafe { data_writer.MediaHeuristicallyBlank() }
                .unwrap_or(VARIANT_FALSE)
                != VARIANT_FALSE;
            media_status_from_state(state, physically_blank, heuristically_blank)
        }
        Err(err) if is_no_media_hresult(err.code()) => "no-media",
        Err(_) => "full",
    };

    if status == "no-media" {
        return (media_label, status, None, None, None);
    }

    // SAFETY: 读取光盘总扇区数与剩余可写扇区数（物理介质层，覆盖空白盘与多区段 CDFS/UDF）
    let total_sectors = unsafe { data_writer.TotalSectorsOnMedia() }
        .ok()
        .filter(|&sectors| sectors > 0)
        .map(|sectors| (sectors as u64).saturating_mul(IMAPI_SECTOR_SIZE as u64));
    // SAFETY: 读取光盘剩余可用扇区数
    let free_sectors = unsafe { data_writer.FreeSectorsOnMedia() }
        .ok()
        .filter(|&sectors| sectors >= 0)
        .map(|sectors| (sectors as u64).saturating_mul(IMAPI_SECTOR_SIZE as u64));

    let (total_bytes, used_bytes, free_bytes) = if status == "blank" {
        let capacity = total_sectors.or_else(|| free_sectors.filter(|&bytes| bytes > 0));
        match capacity {
            Some(total) => (Some(total), Some(0), Some(total)),
            None => (None, None, None),
        }
    } else if let Some(total) = total_sectors {
        let free = free_sectors.unwrap_or(0).min(total);
        (Some(total), Some(total.saturating_sub(free)), Some(free))
    } else if let Some(free) = free_sectors {
        (None, None, Some(free))
    } else {
        (None, None, None)
    };

    (media_label, status, total_bytes, used_bytes, free_bytes)
}

/// 取光驱挂载的首选盘符（如 `E:\`、`F:\`）；若光驱未分配盘符则回退至首个卷路径（如 `\\?\Volume{...}\`），均无时返回空串
fn first_volume_path(recorder: &IDiscRecorder2) -> String {
    // SAFETY: `VolumePathNames` 返回调用方拥有的 SAFEARRAY
    let Ok(raw_array) = (unsafe { recorder.VolumePathNames() }) else {
        return String::new();
    };
    let guard = SafeArrayGuard::new(raw_array);
    let candidates = safearray_strings(guard.as_ptr());
    pick_preferred_volume_path(&candidates)
}

/// 从 IMAPI2 `VolumePathNames` 返回的挂载路径集合中优先挑选带盘符的路径（如 `E:\`、`F:\`），
/// 以便多台同型号刻录机同时接入时按盘符清晰区分；未分配盘符时回退至首个非空卷路径。
fn pick_preferred_volume_path(candidates: &[String]) -> String {
    let mut fallback: Option<&str> = None;
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(trimmed);
        }
        if matches!(
            Path::new(trimmed).components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) {
            return trimmed.to_string();
        }
    }
    fallback.unwrap_or("").to_string()
}

// ── 刻录现成镜像 / 空白盘数据镜像 ──

/// 把一个完整的光盘镜像文件写进光盘（先按需快速擦除，再流式烧录）
pub(super) fn burn_image(job: &BurnJob<'_>, log: &Log) -> Result<(), String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    if job.device.selector.is_empty() {
        return Err("刻录机缺少 IMAPI2 设备标识，无法定位设备".to_string());
    }
    let image_size = std::fs::metadata(job.image_path)
        .map_err(|err| {
            format!(
                "无法读取镜像文件 {}: {}",
                job.image_path.display(),
                crate::contract::gopath::go_io_error_text(&err)
            )
        })?
        .len();

    let _com = ComGuard::init()?;
    let recorder = open_recorder(&BSTR::from(job.device.selector.as_str()))?;
    let recorder_lock = RecorderLock::acquire(&recorder)?;

    if job.flags.blank {
        erase_media(&recorder, log)?;
    }

    let data_writer = prepare_data_writer(&recorder)?;
    let (media_type, media_state) = ensure_media_writable(&data_writer, &recorder, job.flags)?;

    // 覆盖写盘（如 DVD+RW）需要显式开启 ForceOverwrite 才能覆盖原有内容
    let is_overwrite_only = (media_state.0 & IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY.0) != 0;
    if is_overwrite_only && (media_state.0 & IMAPI_FORMAT2_DATA_MEDIA_STATE_BLANK.0) == 0 {
        // SAFETY: 允许在随机覆写介质上覆盖旧数据
        unsafe { data_writer.SetForceOverwrite(VARIANT_TRUE) }
            .map_err(|err| format_imapi_error("设置覆写模式失败", &err))?;
    }

    check_media_capacity(&data_writer, image_size, is_overwrite_only)?;
    configure_write_options(&data_writer, media_type, job.flags, log)?;

    let stream = open_file_stream(job.image_path)?;
    emit_burn_start(job.device, media_type, image_size, job.flags, false, log);
    write_stream_with_progress(&data_writer, &stream, log)?;

    // 先释放独占锁，再按需弹出托盘（避免锁着设备时弹出失败）
    drop(recorder_lock);
    maybe_eject(&recorder, job.flags, log);
    Ok(())
}

// ── 多区段续刻（appendable 光盘直接追加数据） ──

/// 向已有区段的可追加光盘追加文件 / 目录：导入原盘文件系统并流式生成续刻区段。
/// 返回 `Ok(None)` 表示当前光盘没有可导入的前序区段（例如空白盘或刚换了盘），由上层回落到常规镜像刻录。
pub(super) fn burn_append(job: &AppendJob<'_>, log: &Log) -> Result<Option<BurnOutcome>, String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    if job.device.selector.is_empty() {
        return Err("刻录机缺少 IMAPI2 设备标识，无法定位设备".to_string());
    }

    let _com = ComGuard::init()?;
    let recorder = open_recorder(&BSTR::from(job.device.selector.as_str()))?;
    let recorder_lock = RecorderLock::acquire(&recorder)?;

    let data_writer = prepare_data_writer(&recorder)?;
    let (media_type, media_state) = ensure_media_writable(&data_writer, &recorder, job.flags)?;

    // 如果检测与开刻之间用户换成了空白盘，交回上层走 hadris 完整制镜流程
    if (media_state.0 & IMAPI_FORMAT2_DATA_MEDIA_STATE_BLANK.0) != 0 {
        return Ok(None);
    }

    // 读取前序区段的多区段接口列表；无前序区段时回落常规流程
    // SAFETY: `MultisessionInterfaces` 返回调用方拥有的 SAFEARRAY
    let multisession_raw = match unsafe { data_writer.MultisessionInterfaces() } {
        Ok(array) if !array.is_null() => SafeArrayGuard::new(array),
        _ => return Ok(None),
    };
    if safearray_len(multisession_raw.as_ptr()) == 0 {
        return Ok(None);
    }

    // SAFETY: 实例化系统内置的 `MsftFileSystemImage`
    let fs_image: IFileSystemImage =
        unsafe { CoCreateInstance(&MsftFileSystemImage, None, CLSCTX_ALL) }
            .map_err(|err| format_imapi_error("创建 IMAPI2 文件系统镜像失败", &err))?;

    if !job.temp_dir.is_empty() {
        crate::contract::gopath::mkdir_all(job.temp_dir, TEMP_DIR_MODE)
            .map_err(|mkdir_err| format!("无法创建临时目录: {mkdir_err}"))?;
        // SAFETY: 指定 IMAPI2FS 暂存目录
        unsafe { fs_image.SetWorkingDirectory(&BSTR::from(job.temp_dir)) }
            .map_err(|err| format_imapi_error("设置 IMAPI2 临时目录失败", &err))?;
    }

    // SAFETY: 挂入前序区段并限制最大块数为光驱当前剩余空间
    unsafe { fs_image.SetMultisessionInterfaces(multisession_raw.as_ptr()) }
        .map_err(|err| format_imapi_error("挂接光盘多区段信息失败", &err))?;
    let _ = unsafe { fs_image.SetMaxMediaBlocksFromDevice(&recorder) };

    // SAFETY: 导入光盘上原有区段的目录结构（保留已有文件）
    let imported_fs = unsafe { fs_image.ImportFileSystem() }
        .map_err(|err| format_imapi_error("导入光盘原有区段失败", &err))?;
    if imported_fs == FsiFileSystemNone {
        return Ok(None);
    }

    // SAFETY: 统计原有条目数与目标文件系统（检查是否支持 >4 GiB 单文件）
    let existing_files = unsafe { fs_image.FileCount() }.unwrap_or(0);
    let existing_dirs = unsafe { fs_image.DirectoryCount() }.unwrap_or(0);
    let target_filesystems = unsafe { fs_image.FileSystemsToCreate() }.unwrap_or(imported_fs);
    let supports_large_files = (target_filesystems.0 & FsiFileSystemUDF.0) != 0;

    // 显式给了 `--volid` 才覆盖卷标；未给则继承原盘导入的卷标（IMAPI2FS 默认会用时间戳覆盖，需显式回写）
    if let Some(given_volume_id) = job.volume_id.map(str::trim).filter(|text| !text.is_empty()) {
        let cleaned = super::sanitize_volume_id(given_volume_id);
        if cleaned != given_volume_id.to_ascii_uppercase() {
            crate::contract::emit_log(
                log.as_ref(),
                format!("卷标只能用 A-Z、0-9 和下划线，已改成 {cleaned}（原是 {given_volume_id}）"),
            );
        }
        // SAFETY: 设置新卷标
        unsafe { fs_image.SetVolumeName(&BSTR::from(cleaned.as_str())) }
            .map_err(|err| format_imapi_error("设置光盘卷标失败", &err))?;
    } else if let Ok(imported_name) = unsafe { fs_image.ImportedVolumeName() } {
        if !imported_name.to_string().trim().is_empty() {
            // SAFETY: 保留原盘卷标
            let _ = unsafe { fs_image.SetVolumeName(&imported_name) };
        }
    }

    // 若待续刻的输入位于 SMB / 网络共享，先将网络输入暂存到本机临时目录，
    // 防止激光烧录途中网络抖动断流废盘，也避免在整个刻录周期内同时占住大量远端 SMB 句柄
    let staged_inputs = super::staging::stage_data_inputs_if_needed(
        job.inputs,
        supports_large_files,
        ISO_SINGLE_FILE_LIMIT,
        job.temp_dir,
        log,
    )?;

    // SAFETY: 获取虚拟根目录，把本次新增的文件 / 目录挂进去
    let root =
        unsafe { fs_image.Root() }.map_err(|err| format_imapi_error("获取光盘根目录失败", &err))?;
    let added_files = add_inputs_to_fsi(
        &root,
        &staged_inputs.resolved_inputs,
        supports_large_files,
        job.flags.on_conflict,
        log,
    )?;
    if added_files == 0 && job.flags.on_conflict == BurnConflictPolicy::Skip {
        return Err(
            "待追加的文件在光盘中均已存在（当前策略为「跳过同名文件」），无需重复刻录".to_string(),
        );
    }

    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }

    // SAFETY: 生成多区段续刻流（按前序区段 LBA 偏移排布，不重写旧文件数据）
    let image_result = unsafe { fs_image.CreateResultImage() }
        .map_err(|err| format_imapi_error("生成多区段续刻镜像流失败", &err))?;
    let total_blocks = unsafe { image_result.TotalBlocks() }.unwrap_or(0).max(0) as u64;
    let block_size = unsafe { image_result.BlockSize() }
        .unwrap_or(IMAPI_SECTOR_SIZE as i32)
        .max(0) as u64;
    let size_bytes = total_blocks.saturating_mul(block_size);
    let stream = unsafe { image_result.ImageStream() }
        .map_err(|err| format_imapi_error("获取续刻数据流失败", &err))?;

    crate::contract::emit_log(
        log.as_ref(),
        format!(
            "已导入光盘原有区段（{}，原有 {} 个文件 / {} 个目录），本次续刻新增 {} 个文件（{}）",
            fs_systems_label(target_filesystems),
            existing_files,
            existing_dirs,
            added_files,
            format_bytes(size_bytes as i64),
        ),
    );

    // 覆盖写盘（如 DVD+RW）续刻时允许覆写元数据区
    let is_overwrite_only = (media_state.0 & IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY.0) != 0;
    if is_overwrite_only {
        let _ = unsafe { data_writer.SetForceOverwrite(VARIANT_TRUE) };
    }

    configure_write_options(&data_writer, media_type, job.flags, log)?;
    emit_burn_start(job.device, media_type, size_bytes, job.flags, true, log);
    write_stream_with_progress(&data_writer, &stream, log)?;

    drop(recorder_lock);
    maybe_eject(&recorder, job.flags, log);

    let session_tag = if job.device.path.is_empty() {
        "imapi2-session".to_string()
    } else {
        format!("imapi2-session:{}", job.device.path)
    };
    Ok(Some(BurnOutcome {
        image: session_tag,
        size_bytes,
        mode: job.flags.mode,
        close: job.flags.close,
        blank: job.flags.blank,
    }))
}

/// 实例化并配置 `IDiscFormat2Data`（绑定光驱 + 设置客户端名）
fn prepare_data_writer(recorder: &IDiscRecorder2) -> Result<IDiscFormat2Data, String> {
    // SAFETY: 实例化系统内置的 `MsftDiscFormat2Data`
    let data_writer: IDiscFormat2Data =
        unsafe { CoCreateInstance(&MsftDiscFormat2Data, None, CLSCTX_ALL) }
            .map_err(|err| format_imapi_error("创建 IMAPI2 刻录引擎失败", &err))?;
    // SAFETY: 绑定刻录机与客户端名称
    unsafe { data_writer.SetRecorder(recorder) }
        .map_err(|err| format_imapi_error("绑定刻录机失败", &err))?;
    unsafe { data_writer.SetClientName(&BSTR::from(APP_NAME)) }
        .map_err(|err| format_imapi_error("设置刻录客户端名失败", &err))?;
    Ok(data_writer)
}

/// 校验当前介质存在且允许数据写入，返回物理介质类型与状态位
fn ensure_media_writable(
    data_writer: &IDiscFormat2Data,
    recorder: &IDiscRecorder2,
    flags: &BurnFlags,
) -> Result<(IMAPI_MEDIA_PHYSICAL_TYPE, IMAPI_FORMAT2_DATA_MEDIA_STATE), String> {
    // SAFETY: 查询物理介质类型
    let media_type = unsafe { data_writer.CurrentPhysicalMediaType() }
        .map_err(|err| format_imapi_error("检测光盘介质失败", &err))?;
    if media_type == IMAPI_MEDIA_TYPE_UNKNOWN {
        return Err("光驱里没有放入光盘或介质无法识别".to_string());
    }

    // SAFETY: 检查当前介质状态与写入支持
    let media_state = unsafe { data_writer.CurrentMediaStatus() }
        .map_err(|err| format_imapi_error("读取光盘状态失败", &err))?;
    let state_bits = media_state.0;

    if (state_bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_DAMAGED.0) != 0 {
        return Err("光盘介质已损坏，无法写入".to_string());
    }
    if (state_bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_FINALIZED.0) != 0 {
        return Err("这张光盘已封盘定稿，无法继续写入；请更换空白或可追加光盘".to_string());
    }
    if (state_bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_WRITE_PROTECTED.0) != 0 {
        return Err("光盘处于写保护状态，无法写入".to_string());
    }
    if (state_bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_ERASE_REQUIRED.0) != 0 && !flags.blank {
        return Err("这张可擦写光盘需要先擦空才能重写，请加上 --blank 后重试".to_string());
    }
    if (state_bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_UNSUPPORTED_MEDIA.0) != 0 {
        return Err(format!(
            "当前光盘（{}）不支持数据刻录",
            media_type_name(media_type)
        ));
    }

    let media_supported =
        unsafe { data_writer.IsCurrentMediaSupported(recorder) }.unwrap_or(VARIANT_FALSE);
    if media_supported == VARIANT_FALSE {
        return Err(format!(
            "当前光盘（{}）不支持数据刻录或已写满",
            media_type_name(media_type)
        ));
    }

    Ok((media_type, media_state))
}

/// 预检镜像体积是否超出光盘剩余容量（覆盖写介质以总容量为准）
fn check_media_capacity(
    data_writer: &IDiscFormat2Data,
    image_size: u64,
    is_overwrite_only: bool,
) -> Result<(), String> {
    // SAFETY: 读取光盘可用扇区数
    let available_sectors = if is_overwrite_only {
        unsafe { data_writer.TotalSectorsOnMedia() }.ok()
    } else {
        unsafe { data_writer.FreeSectorsOnMedia() }.ok()
    };
    if let Some(sectors) = available_sectors
        && sectors > 0
    {
        let available_bytes = (sectors as u64).saturating_mul(IMAPI_SECTOR_SIZE as u64);
        if image_size > available_bytes {
            return Err(format!(
                "镜像体积 {} 超过光盘可用容量 {}",
                format_bytes(image_size as i64),
                format_bytes(available_bytes as i64)
            ));
        }
    }
    Ok(())
}

/// 设置封盘策略与倍速
fn configure_write_options(
    data_writer: &IDiscFormat2Data,
    media_type: IMAPI_MEDIA_PHYSICAL_TYPE,
    flags: &BurnFlags,
    log: &Log,
) -> Result<(), String> {
    let should_close = flags.close || flags.mode == BurnMode::Mastered;
    // SAFETY: `SetForceMediaToBeClosed` 控制是否封盘定稿
    unsafe { data_writer.SetForceMediaToBeClosed(bool_to_variant(should_close)) }
        .map_err(|err| format_imapi_error("设置封盘选项失败", &err))?;

    if flags.speed > 0 {
        // SAFETY: 读取光驱对当前盘支持的全部写入速度（单位：扇区/秒）
        let supported_speeds = match unsafe { data_writer.SupportedWriteSpeeds() } {
            Ok(raw) if !raw.is_null() => {
                let guard = SafeArrayGuard::new(raw);
                safearray_i32s(guard.as_ptr())
            }
            _ => Vec::new(),
        };
        let requested_sps = choose_write_speed(media_type, flags.speed, &supported_speeds);
        // SAFETY: 向光驱请求写入速度（允许光驱按最接近档位微调）
        if let Err(err) = unsafe { data_writer.SetWriteSpeed(requested_sps, VARIANT_FALSE) } {
            crate::contract::emit_log(
                log.as_ref(),
                format!(
                    "设置 {}x 刻录速度未生效，将由光驱自动协商（{}）",
                    flags.speed,
                    format_imapi_error("SetWriteSpeed", &err)
                ),
            );
        }
    }
    Ok(())
}

/// 挂接进度回调并执行同步刻录
fn write_stream_with_progress(
    data_writer: &IDiscFormat2Data,
    stream: &IStream,
    log: &Log,
) -> Result<(), String> {
    let sink: DDiscFormat2DataEvents = DataEventsSink::new(log.clone()).into();
    let sink_unknown: IUnknown = sink
        .cast()
        .map_err(|err| format_imapi_error("转换进度事件接口失败", &err))?;
    let source_unknown: IUnknown = data_writer
        .cast()
        .map_err(|err| format_imapi_error("转换刻录引擎接口失败", &err))?;
    let _connection =
        ConnectionGuard::advise(&source_unknown, &DDiscFormat2DataEvents::IID, &sink_unknown)?;

    // SAFETY: `stream` 是合法的只读 `IStream`，进度通过已注册的连接点回调送出
    let write_result = unsafe { data_writer.Write(stream) };
    if let Err(err) = write_result {
        if err.code() == E_IMAPI_REQUEST_CANCELLED || cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        return Err(format_imapi_error("刻录失败", &err));
    }
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    Ok(())
}

/// 判断当前光驱内的介质是否为支持直接从头整盘覆写的可重写光盘（如已格式化的 DVD+RW / DVD-RAM）
fn is_recorder_overwrite_only(recorder: &IDiscRecorder2) -> bool {
    let Ok(data_writer) = prepare_data_writer(recorder) else {
        return false;
    };
    // SAFETY: `data_writer` 已绑定 `recorder`，只读查询当前介质状态位
    unsafe { data_writer.CurrentMediaStatus() }
        .is_ok_and(|state| (state.0 & IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY.0) != 0)
}

/// 快速擦除可擦写光盘（带实时进度日志；对支持直接整盘覆写的 DVD+RW / DVD-RAM 自动交由后续流式覆写）
fn erase_media(recorder: &IDiscRecorder2, log: &Log) -> Result<(), String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    // SAFETY: 实例化系统内置的 `MsftDiscFormat2Erase`
    let eraser: IDiscFormat2Erase =
        unsafe { CoCreateInstance(&MsftDiscFormat2Erase, None, CLSCTX_ALL) }
            .map_err(|err| format_imapi_error("创建光盘擦除引擎失败", &err))?;
    // SAFETY: 绑定光驱与客户端名
    unsafe { eraser.SetRecorder(recorder) }
        .map_err(|err| format_imapi_error("绑定擦除光驱失败", &err))?;
    unsafe { eraser.SetClientName(&BSTR::from(APP_NAME)) }
        .map_err(|err| format_imapi_error("设置擦除客户端名失败", &err))?;

    let erasable = unsafe { eraser.IsCurrentMediaSupported(recorder) }.unwrap_or(VARIANT_FALSE);
    if erasable == VARIANT_FALSE {
        if is_recorder_overwrite_only(recorder) {
            crate::contract::emit_log(
                log.as_ref(),
                "当前可重写光盘支持直接整盘覆写，跳过独立擦除步骤，开刻后将从头覆盖并释放全部空间"
                    .to_string(),
            );
            return Ok(());
        }
        return Err(
            "当前光盘介质不可擦除（仅 CD-RW / DVD-RW / DVD+RW / DVD-RAM / BD-RE 等可重写光盘支持 --blank）"
                .to_string(),
        );
    }

    // 快速擦除（与 macOS `drutil erase quick` / Linux `blank=as_needed` 同口径）
    unsafe { eraser.SetFullErase(VARIANT_FALSE) }
        .map_err(|err| format_imapi_error("设置快速擦除模式失败", &err))?;

    let sink: DDiscFormat2EraseEvents = EraseEventsSink::new(log.clone()).into();
    let sink_unknown: IUnknown = sink
        .cast()
        .map_err(|err| format_imapi_error("转换擦除事件接口失败", &err))?;
    let source_unknown: IUnknown = eraser
        .cast()
        .map_err(|err| format_imapi_error("转换擦除引擎接口失败", &err))?;
    let _connection = ConnectionGuard::advise(
        &source_unknown,
        &DDiscFormat2EraseEvents::IID,
        &sink_unknown,
    )?;

    crate::contract::emit_log(log.as_ref(), "正在快速擦除可擦写光盘…".to_string());
    // SAFETY: 执行同步快速擦除
    unsafe { eraser.EraseMedia() }.map_err(|err| format_imapi_error("擦除光盘失败", &err))?;
    crate::contract::emit_log(log.as_ref(), "光盘擦除完成".to_string());
    Ok(())
}

/// 刻录完成后的可选弹出（弹出失败只记日志，不把已写完的数据判成失败）
fn maybe_eject(recorder: &IDiscRecorder2, flags: &BurnFlags, log: &Log) {
    if flags.no_eject {
        return;
    }
    // SAFETY: 弹出光驱托盘
    if let Err(err) = unsafe { recorder.EjectMedia() } {
        crate::contract::emit_log(
            log.as_ref(),
            format!(
                "刻录已完成，但自动弹出托盘失败（可手动弹出）：{}",
                err.message()
            ),
        );
    }
}

/// 记录开刻摘要行（光驱、介质、数据量、封盘与多区段模式）
fn emit_burn_start(
    device: &BurnDevice,
    media_type: IMAPI_MEDIA_PHYSICAL_TYPE,
    size_bytes: u64,
    flags: &BurnFlags,
    is_append: bool,
    log: &Log,
) {
    let drive_name = format!("{} {}", device.vendor.trim(), device.product.trim());
    let drive_name = drive_name.trim();
    let drive_label = if drive_name.is_empty() {
        device.path.as_str()
    } else {
        drive_name
    };
    let mode_text = if flags.close || flags.mode == BurnMode::Mastered {
        "烧完封盘"
    } else if is_append {
        "多区段续刻（不封盘）"
    } else {
        "多区段（不封盘）"
    };
    crate::contract::emit_log(
        log.as_ref(),
        format!(
            "开始刻录到 {drive_label}（{}，{}，{}，{mode_text}）",
            if device.path.is_empty() {
                "无盘符"
            } else {
                device.path.as_str()
            },
            media_type_name(media_type),
            format_bytes(size_bytes as i64),
        ),
    );
}

// ── 向 IMAPI2FS 虚拟根目录添加输入文件 / 目录 ──

/// 把本次要追加的输入按与 `master::build_tree` 一致的规则挂进 `root`：
/// 单个目录输入展开内容到根；多个输入或单个文件各自以文件名落在根下；遇到原盘已有同名文件按 `on_conflict` 处理。
fn add_inputs_to_fsi(
    root: &IFsiDirectoryItem,
    inputs: &[String],
    supports_large_files: bool,
    on_conflict: BurnConflictPolicy,
    log: &Log,
) -> Result<usize, String> {
    let mut added_files = 0usize;
    if inputs.len() == 1 && Path::new(&inputs[0]).is_dir() {
        add_directory_contents_to_fsi(
            root,
            Path::new(&inputs[0]),
            supports_large_files,
            on_conflict,
            &mut added_files,
            log,
        )?;
        return Ok(added_files);
    }

    for input in inputs {
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        let source_path = Path::new(input);
        let raw_name = crate::contract::gopath::base(input);
        if source_path.is_dir() {
            if let Some(target_dir) = open_or_create_fsi_dir(root, &raw_name, on_conflict, log)? {
                add_directory_contents_to_fsi(
                    &target_dir,
                    source_path,
                    supports_large_files,
                    on_conflict,
                    &mut added_files,
                    log,
                )?;
            }
        } else if add_file_to_fsi(
            root,
            source_path,
            &raw_name,
            supports_large_files,
            on_conflict,
            log,
        )? {
            added_files += 1;
        }
    }
    Ok(added_files)
}

/// 递归把主机目录里的文件与子目录加入指定 IMAPI2FS 虚拟目录
fn add_directory_contents_to_fsi(
    target_dir: &IFsiDirectoryItem,
    host_dir: &Path,
    supports_large_files: bool,
    on_conflict: BurnConflictPolicy,
    added_files: &mut usize,
    log: &Log,
) -> Result<(), String> {
    let entries = std::fs::read_dir(host_dir).map_err(|err| {
        format!(
            "读取目录失败 {}: {}",
            host_dir.display(),
            crate::contract::gopath::go_io_error_text(&err)
        )
    })?;
    // 排序保证写入顺序确定
    let mut children: Vec<std::path::PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            format!(
                "读取目录项失败 {}: {}",
                host_dir.display(),
                crate::contract::gopath::go_io_error_text(&err)
            )
        })?;
        children.push(entry.path());
    }
    children.sort();

    for child_path in children {
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        let Some(name_os) = child_path.file_name() else {
            continue;
        };
        let entry_name = name_os.to_string_lossy().into_owned();
        let metadata = std::fs::metadata(&child_path).map_err(|err| {
            format!(
                "读取文件信息失败 {}: {}",
                child_path.display(),
                crate::contract::gopath::go_io_error_text(&err)
            )
        })?;
        if metadata.is_dir() {
            if let Some(sub_dir) =
                open_or_create_fsi_dir(target_dir, &entry_name, on_conflict, log)?
            {
                add_directory_contents_to_fsi(
                    &sub_dir,
                    &child_path,
                    supports_large_files,
                    on_conflict,
                    added_files,
                    log,
                )?;
            }
        } else if metadata.is_file()
            && add_file_to_fsi(
                target_dir,
                &child_path,
                &entry_name,
                supports_large_files,
                on_conflict,
                log,
            )?
        {
            *added_files += 1;
        }
    }
    Ok(())
}

/// 在 IMAPI2FS 虚拟目录中打开已有同名子目录（合并）或创建新子目录；若同名位置已是文件则按冲突策略处理
fn open_or_create_fsi_dir(
    parent: &IFsiDirectoryItem,
    raw_name: &str,
    on_conflict: BurnConflictPolicy,
    log: &Log,
) -> Result<Option<IFsiDirectoryItem>, String> {
    let mut candidate = raw_name.to_string();
    let mut suffix = 2usize;
    loop {
        let bstr_name = BSTR::from(candidate.as_str());
        // SAFETY: 检查当前虚拟目录下是否已存在同名项
        match unsafe { parent.get_Item(&bstr_name) } {
            Ok(existing) => {
                if let Ok(existing_dir) = existing.cast::<IFsiDirectoryItem>() {
                    return Ok(Some(existing_dir));
                }
                match on_conflict {
                    BurnConflictPolicy::Fail => {
                        return Err(format!(
                            "光盘中已存在同名文件 `{raw_name}`（与待追加文件夹同名，当前策略为「遇同名报错」），已取消刻录"
                        ));
                    }
                    BurnConflictPolicy::Skip => {
                        crate::contract::emit_log(
                            log.as_ref(),
                            format!("跳过与光盘已有文件同名的目录: {raw_name}"),
                        );
                        return Ok(None);
                    }
                    BurnConflictPolicy::Rename | BurnConflictPolicy::Overwrite => {
                        candidate = format!("{raw_name}-{suffix}");
                        suffix += 1;
                    }
                }
            }
            Err(_) => {
                if candidate != raw_name {
                    crate::contract::emit_log(
                        log.as_ref(),
                        format!("光盘已有同名文件，目录改名为: {raw_name} -> {candidate}"),
                    );
                }
                // SAFETY: 在父目录下新建子目录
                unsafe { parent.AddDirectory(&bstr_name) }.map_err(|err| {
                    format_imapi_error(&format!("创建光盘目录 {candidate} 失败"), &err)
                })?;
                let created = unsafe { parent.get_Item(&bstr_name) }.map_err(|err| {
                    format_imapi_error(&format!("打开光盘目录 {candidate} 失败"), &err)
                })?;
                let dir_item = created
                    .cast::<IFsiDirectoryItem>()
                    .map_err(|err| format_imapi_error("转换光盘目录对象失败", &err))?;
                return Ok(Some(dir_item));
            }
        }
    }
}

/// 把单个主机文件加入 IMAPI2FS 虚拟目录（按 `on_conflict` 执行改名、跳过、覆盖入口或报错）
fn add_file_to_fsi(
    parent: &IFsiDirectoryItem,
    host_path: &Path,
    raw_name: &str,
    supports_large_files: bool,
    on_conflict: BurnConflictPolicy,
    log: &Log,
) -> Result<bool, String> {
    let file_size = std::fs::metadata(host_path)
        .map_err(|err| {
            format!(
                "读取文件信息失败 {}: {}",
                host_path.display(),
                crate::contract::gopath::go_io_error_text(&err)
            )
        })?
        .len();
    if file_size > ISO_SINGLE_FILE_LIMIT && !supports_large_files {
        return Err(format!(
            "文件 {}（{}）超过 4 GiB，当前可追加光盘的原有区段不含 UDF，无法直接追加超大单文件；请使用空白光盘刻录（会自动启用 ISO + UDF 桥）",
            raw_name,
            format_bytes(file_size as i64)
        ));
    }

    let raw_bstr = BSTR::from(raw_name);
    let mut candidate = raw_name.to_string();
    // SAFETY: 检查是否存在同名项
    if let Ok(existing) = unsafe { parent.get_Item(&raw_bstr) } {
        let existing_is_dir = existing.cast::<IFsiDirectoryItem>().is_ok();
        match on_conflict {
            BurnConflictPolicy::Fail => {
                let kind_label = if existing_is_dir {
                    "文件夹"
                } else {
                    "文件"
                };
                return Err(format!(
                    "光盘中已存在同名{kind_label} `{raw_name}`（当前策略为「遇同名报错」），已取消刻录"
                ));
            }
            BurnConflictPolicy::Skip => {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("跳过光盘已有同名条目: {raw_name}"),
                );
                return Ok(false);
            }
            BurnConflictPolicy::Overwrite if !existing_is_dir => {
                // SAFETY: 在新区段目录表中移除旧文件指向（原版物理扇区在盘上仍保留）
                unsafe { parent.Remove(&raw_bstr) }.map_err(|err| {
                    format_imapi_error(&format!("替换光盘同名文件 {raw_name} 失败"), &err)
                })?;
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("覆盖光盘同名文件目录入口（原版占用的旧物理扇区仍保留）: {raw_name}"),
                );
            }
            BurnConflictPolicy::Rename | BurnConflictPolicy::Overwrite => {
                let extension = crate::contract::gopath::ext(raw_name);
                let stem = raw_name.strip_suffix(extension).unwrap_or(raw_name);
                let mut suffix = 2usize;
                candidate = format!("{stem}-{suffix}{extension}");
                while unsafe { parent.get_Item(&BSTR::from(candidate.as_str())) }.is_ok() {
                    suffix += 1;
                    candidate = format!("{stem}-{suffix}{extension}");
                }
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("光盘已有同名条目，本次追加改名为: {raw_name} -> {candidate}"),
                );
            }
        }
    }

    let stream = open_file_stream(host_path)?;
    // SAFETY: IMAPI2FS 会对 `stream` 增加引用计数并持有到写入完成
    unsafe { parent.AddFile(&BSTR::from(candidate.as_str()), &stream) }
        .map_err(|err| format_imapi_error(&format!("添加文件 {candidate} 失败"), &err))?;
    Ok(true)
}

/// 用 Win32 `SHCreateStreamOnFileEx` 打开只读 COM `IStream`
fn open_file_stream(path: &Path) -> Result<IStream, String> {
    let mut wide_path: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide_path.push(0);
    // SAFETY: `wide_path` 是以 NUL 结尾的 UTF-16 路径
    unsafe {
        SHCreateStreamOnFileEx(
            PCWSTR::from_raw(wide_path.as_ptr()),
            STGM_READ.0 | STGM_SHARE_DENY_WRITE.0,
            0,
            false,
            None,
        )
    }
    .map_err(|err| format_imapi_error(&format!("打开文件流 {} 失败", path.display()), &err))
}

// ── COM 事件回调：刻录进度 + 擦除进度 + 取消检查 ──

/// 刻录事件回调状态（去重阶段切换、节流进度条、记录写入起点用于速度估算）
struct BurnEventState {
    last_action: Option<IMAPI_FORMAT2_DATA_WRITE_ACTION>,
    writing_started_at: Option<Instant>,
    last_progress_at: Option<Instant>,
    last_total_bytes: u64,
    emitted_writing_done: bool,
}

/// 实现 `DDiscFormat2DataEvents`（同时响应 `IDispatch::Invoke` 与 vtable `Update`）
#[implement(DDiscFormat2DataEvents)]
struct DataEventsSink {
    log: Log,
    state: Mutex<BurnEventState>,
    cancel_sent: AtomicBool,
}

impl DataEventsSink {
    fn new(log: Log) -> Self {
        Self {
            log,
            state: Mutex::new(BurnEventState {
                last_action: None,
                writing_started_at: None,
                last_progress_at: None,
                last_total_bytes: 0,
                emitted_writing_done: false,
            }),
            cancel_sent: AtomicBool::new(false),
        }
    }

    fn handle_update(&self, object: Option<IDispatch>, progress: Option<IDispatch>) {
        if cancel::is_cancel_requested()
            && !self.cancel_sent.swap(true, Ordering::SeqCst)
            && let Some(format_data) = object
                .as_ref()
                .and_then(|dispatch| dispatch.cast::<IDiscFormat2Data>().ok())
        {
            crate::contract::emit_log(
                self.log.as_ref(),
                "正在取消刻录，等待光驱安全收尾…".to_string(),
            );
            // SAFETY: IMAPI2 允许在进度回调中请求中止当前写入
            let _ = unsafe { format_data.CancelWrite() };
        }

        let Some(args) = progress
            .as_ref()
            .and_then(|dispatch| dispatch.cast::<IDiscFormat2DataEventArgs>().ok())
        else {
            return;
        };

        // SAFETY: 读取当前阶段与进度指标
        let Ok(action) = (unsafe { args.CurrentAction() }) else {
            return;
        };
        let mut guard = self.state.lock().expect("刻录进度状态锁");
        let action_changed = guard.last_action != Some(action);
        guard.last_action = Some(action);

        if action == IMAPI_FORMAT2_DATA_WRITE_ACTION_WRITING_DATA {
            let now = Instant::now();
            let started = *guard.writing_started_at.get_or_insert(now);
            let due = guard
                .last_progress_at
                .is_none_or(|previous| now.duration_since(previous) >= PROGRESS_INTERVAL);
            if due {
                // SAFETY: `IDiscFormat2DataEventArgs` 继承 `IWriteEngine2EventArgs`
                let start_lba = unsafe { args.StartLba() }.unwrap_or(0);
                let sector_count = unsafe { args.SectorCount() }.unwrap_or(0);
                let last_written = unsafe { args.LastWrittenLba() }.unwrap_or(start_lba);
                let remaining_secs = unsafe { args.RemainingTime() }.unwrap_or(0);
                if sector_count > 0 {
                    let written_sectors = if last_written >= start_lba {
                        (last_written - start_lba + 1).clamp(0, sector_count) as u64
                    } else {
                        0
                    };
                    let total_sectors = sector_count as u64;
                    let done_bytes = written_sectors.saturating_mul(IMAPI_SECTOR_SIZE as u64);
                    let total_bytes = total_sectors.saturating_mul(IMAPI_SECTOR_SIZE as u64);
                    guard.last_total_bytes = total_bytes;
                    let percent = (done_bytes as f64 / total_bytes as f64 * 100.0).min(100.0);
                    let elapsed = now.duration_since(started).as_secs_f64();
                    let speed_bps = if elapsed > 0.2 && done_bytes > 0 {
                        done_bytes as f64 / elapsed
                    } else {
                        0.0
                    };
                    let remaining_text = if remaining_secs > 0 {
                        format_duration_secs(remaining_secs as f64)
                    } else if speed_bps > 0.0 {
                        format_duration_secs(
                            total_bytes.saturating_sub(done_bytes) as f64 / speed_bps,
                        )
                    } else {
                        "--".to_string()
                    };
                    let speed_segment = if speed_bps > 0.0 {
                        format!(" | {}/s", format_bytes(speed_bps as i64))
                    } else {
                        String::new()
                    };
                    crate::contract::emit_log(
                        self.log.as_ref(),
                        format!(
                            "刻录中 {} {percent:.1}% | {}/{}{speed_segment} | 剩余 {remaining_text}",
                            render_progress_bar(percent / 100.0, PROGRESS_BAR_WIDTH),
                            format_bytes(done_bytes as i64),
                            format_bytes(total_bytes as i64),
                        ),
                    );
                    if done_bytes >= total_bytes {
                        guard.emitted_writing_done = true;
                    }
                    guard.last_progress_at = Some(now);
                }
            }
            return;
        }

        if action_changed {
            // 数据写入切入封尾阶段时补发一条 100% 进度，避免 GUI 进度条长时间停在上一次采样值
            if matches!(
                action,
                IMAPI_FORMAT2_DATA_WRITE_ACTION_FINALIZATION
                    | IMAPI_FORMAT2_DATA_WRITE_ACTION_VERIFYING
                    | IMAPI_FORMAT2_DATA_WRITE_ACTION_COMPLETED
            ) && guard.last_total_bytes > 0
                && !guard.emitted_writing_done
            {
                let total_bytes = guard.last_total_bytes;
                guard.emitted_writing_done = true;
                crate::contract::emit_log(
                    self.log.as_ref(),
                    format!(
                        "刻录中 {} 100.0% | {}/{}",
                        render_progress_bar(1.0, PROGRESS_BAR_WIDTH),
                        format_bytes(total_bytes as i64),
                        format_bytes(total_bytes as i64),
                    ),
                );
            }
            if let Some(message) = write_action_label(action) {
                crate::contract::emit_log(self.log.as_ref(), message.to_string());
            }
        }
    }
}

impl IDispatch_Impl for DataEventsSink_Impl {
    fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _itinfo: u32, _lcid: u32) -> windows::core::Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        _riid: *const GUID,
        _rgsznames: *const PCWSTR,
        _cnames: u32,
        _lcid: u32,
        _rgdispid: *mut i32,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(
        &self,
        dispidmember: i32,
        _riid: *const GUID,
        _lcid: u32,
        _wflags: DISPATCH_FLAGS,
        pdispparams: *const DISPPARAMS,
        _pvarresult: *mut VARIANT,
        _pexcepinfo: *mut EXCEPINFO,
        _puargerr: *mut u32,
    ) -> windows::core::Result<()> {
        if dispidmember != DISPID_DDISCFORMAT2DATAEVENTS_UPDATE as i32 {
            return Err(DISP_E_MEMBERNOTFOUND.into());
        }
        if !pdispparams.is_null() {
            // SAFETY: COM 按契约传入有效 `DISPPARAMS`，`rgvarg` 参数顺序与 IDL 相反
            let params = unsafe { &*pdispparams };
            if !params.rgvarg.is_null() && params.cArgs >= 2 {
                let args =
                    unsafe { std::slice::from_raw_parts(params.rgvarg, params.cArgs as usize) };
                let progress = variant_to_dispatch(&args[0]);
                let object = variant_to_dispatch(&args[1]);
                self.handle_update(object, progress);
            }
        }
        Ok(())
    }
}

impl DDiscFormat2DataEvents_Impl for DataEventsSink_Impl {
    fn Update(
        &self,
        object: windows::core::Ref<'_, IDispatch>,
        progress: windows::core::Ref<'_, IDispatch>,
    ) -> windows::core::Result<()> {
        self.handle_update(object.clone(), progress.clone());
        Ok(())
    }
}

/// 实现 `DDiscFormat2EraseEvents`（节流输出擦除进度条）
#[implement(DDiscFormat2EraseEvents)]
struct EraseEventsSink {
    log: Log,
    last_progress_at: Mutex<Option<Instant>>,
}

impl EraseEventsSink {
    fn new(log: Log) -> Self {
        Self {
            log,
            last_progress_at: Mutex::new(None),
        }
    }

    fn handle_update(&self, elapsed_seconds: i32, estimated_total_seconds: i32) {
        let now = Instant::now();
        let mut guard = self.last_progress_at.lock().expect("擦除进度锁");
        let due = guard.is_none_or(|previous| now.duration_since(previous) >= PROGRESS_INTERVAL);
        if !due {
            return;
        }
        let total = estimated_total_seconds.max(1) as f64;
        let elapsed = elapsed_seconds.max(0) as f64;
        let percent = (elapsed / total * 100.0).min(99.9);
        let remaining = (total - elapsed).max(0.0);
        crate::contract::emit_log(
            self.log.as_ref(),
            format!(
                "擦除中 {} {percent:.1}% | 已用 {} | 剩余 {}",
                render_progress_bar(percent / 100.0, PROGRESS_BAR_WIDTH),
                format_duration_secs(elapsed),
                format_duration_secs(remaining),
            ),
        );
        *guard = Some(now);
    }
}

impl IDispatch_Impl for EraseEventsSink_Impl {
    fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _itinfo: u32, _lcid: u32) -> windows::core::Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        _riid: *const GUID,
        _rgsznames: *const PCWSTR,
        _cnames: u32,
        _lcid: u32,
        _rgdispid: *mut i32,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(
        &self,
        dispidmember: i32,
        _riid: *const GUID,
        _lcid: u32,
        _wflags: DISPATCH_FLAGS,
        pdispparams: *const DISPPARAMS,
        _pvarresult: *mut VARIANT,
        _pexcepinfo: *mut EXCEPINFO,
        _puargerr: *mut u32,
    ) -> windows::core::Result<()> {
        if dispidmember != DISPID_IDISCFORMAT2ERASEEVENTS_UPDATE as i32 {
            return Err(DISP_E_MEMBERNOTFOUND.into());
        }
        if !pdispparams.is_null() {
            // SAFETY: `Update(object, elapsedSeconds, estimatedTotalSeconds)` 参数逆序存放
            let params = unsafe { &*pdispparams };
            if !params.rgvarg.is_null() && params.cArgs >= 3 {
                let args =
                    unsafe { std::slice::from_raw_parts(params.rgvarg, params.cArgs as usize) };
                let estimated = variant_to_i32(&args[0]).unwrap_or(0);
                let elapsed = variant_to_i32(&args[1]).unwrap_or(0);
                self.handle_update(elapsed, estimated);
            }
        }
        Ok(())
    }
}

impl DDiscFormat2EraseEvents_Impl for EraseEventsSink_Impl {
    fn Update(
        &self,
        _object: windows::core::Ref<'_, IDispatch>,
        elapsedseconds: i32,
        estimatedtotalseconds: i32,
    ) -> windows::core::Result<()> {
        self.handle_update(elapsedseconds, estimatedtotalseconds);
        Ok(())
    }
}

// ── SAFEARRAY / VARIANT 解析辅助 ──

fn bool_to_variant(value: bool) -> VARIANT_BOOL {
    if value { VARIANT_TRUE } else { VARIANT_FALSE }
}

/// 获取一维 SAFEARRAY 的元素数量
fn safearray_len(array: *const SAFEARRAY) -> usize {
    if array.is_null() {
        return 0;
    }
    // SAFETY: 读取一维 SAFEARRAY 的上下界
    let (Ok(lower), Ok(upper)) = (unsafe { SafeArrayGetLBound(array, 1) }, unsafe {
        SafeArrayGetUBound(array, 1)
    }) else {
        return 0;
    };
    if upper < lower {
        return 0;
    }
    (upper - lower + 1) as usize
}

/// 从一维 SAFEARRAY（元素为 `VARIANT` 或 `BSTR`）提取字符串列表
fn safearray_strings(array: *const SAFEARRAY) -> Vec<String> {
    let count = safearray_len(array);
    if count == 0 {
        return Vec::new();
    }
    // SAFETY: 查询元素变体类型并锁住连续缓冲区
    let Ok(vartype) = (unsafe { SafeArrayGetVartype(array) }) else {
        return Vec::new();
    };
    let mut data_ptr = std::ptr::null_mut();
    if unsafe { SafeArrayAccessData(array, &mut data_ptr) }.is_err() || data_ptr.is_null() {
        return Vec::new();
    }
    let mut results = Vec::with_capacity(count);
    if vartype == VT_VARIANT {
        let variants = unsafe { std::slice::from_raw_parts(data_ptr as *const VARIANT, count) };
        for item in variants {
            if let Some(text) = variant_to_string(item) {
                results.push(text);
            }
        }
    } else if vartype == VT_BSTR {
        let strings = unsafe { std::slice::from_raw_parts(data_ptr as *const BSTR, count) };
        for item in strings {
            results.push(item.to_string());
        }
    }
    // SAFETY: 与 `SafeArrayAccessData` 配对解锁
    let _ = unsafe { SafeArrayUnaccessData(array) };
    results
}

/// 从一维 SAFEARRAY（元素为 `VARIANT` 或 `i32`）提取整数列表
fn safearray_i32s(array: *const SAFEARRAY) -> Vec<i32> {
    let count = safearray_len(array);
    if count == 0 {
        return Vec::new();
    }
    // SAFETY: 查询元素变体类型并锁住连续缓冲区
    let Ok(vartype) = (unsafe { SafeArrayGetVartype(array) }) else {
        return Vec::new();
    };
    let mut data_ptr = std::ptr::null_mut();
    if unsafe { SafeArrayAccessData(array, &mut data_ptr) }.is_err() || data_ptr.is_null() {
        return Vec::new();
    }
    let mut results = Vec::with_capacity(count);
    if vartype == VT_VARIANT {
        let variants = unsafe { std::slice::from_raw_parts(data_ptr as *const VARIANT, count) };
        for item in variants {
            if let Some(number) = variant_to_i32(item) {
                results.push(number);
            }
        }
    } else if vartype == VT_I4 || vartype == VT_UI4 || vartype == VT_INT || vartype == VT_UINT {
        let numbers = unsafe { std::slice::from_raw_parts(data_ptr as *const i32, count) };
        results.extend_from_slice(numbers);
    }
    // SAFETY: 与 `SafeArrayAccessData` 配对解锁
    let _ = unsafe { SafeArrayUnaccessData(array) };
    results
}

fn variant_to_string(variant: &VARIANT) -> Option<String> {
    // SAFETY: 先检查 `vt` 标志再读取对应的联合体分支
    let inner = unsafe { &*variant.Anonymous.Anonymous };
    if inner.vt == VT_BSTR {
        Some(unsafe { inner.Anonymous.bstrVal.to_string() })
    } else {
        None
    }
}

fn variant_to_i32(variant: &VARIANT) -> Option<i32> {
    // SAFETY: 先检查 `vt` 标志再读取对应的联合体分支
    let inner = unsafe { &*variant.Anonymous.Anonymous };
    match inner.vt {
        VT_I4 => Some(unsafe { inner.Anonymous.lVal }),
        VT_UI4 => Some(unsafe { inner.Anonymous.ulVal as i32 }),
        VT_INT => Some(unsafe { inner.Anonymous.intVal }),
        VT_UINT => Some(unsafe { inner.Anonymous.uintVal as i32 }),
        VT_I2 => Some(unsafe { inner.Anonymous.iVal as i32 }),
        _ => None,
    }
}

fn variant_to_dispatch(variant: &VARIANT) -> Option<IDispatch> {
    // SAFETY: 先检查 `vt` 标志再读取对应的接口指针分支
    let inner = unsafe { &*variant.Anonymous.Anonymous };
    let byref_dispatch = VARENUM(VT_DISPATCH.0 | VT_BYREF.0);
    let byref_unknown = VARENUM(VT_UNKNOWN.0 | VT_BYREF.0);
    if inner.vt == VT_DISPATCH {
        unsafe { (*inner.Anonymous.pdispVal).clone() }
    } else if inner.vt == VT_UNKNOWN {
        unsafe {
            (*inner.Anonymous.punkVal)
                .as_ref()
                .and_then(|unknown| unknown.cast::<IDispatch>().ok())
        }
    } else if inner.vt == byref_dispatch {
        let ptr = unsafe { inner.Anonymous.ppdispVal };
        if ptr.is_null() {
            None
        } else {
            unsafe { (*ptr).clone() }
        }
    } else if inner.vt == byref_unknown {
        let ptr = unsafe { inner.Anonymous.ppunkVal };
        if ptr.is_null() {
            None
        } else {
            unsafe {
                (*ptr)
                    .as_ref()
                    .and_then(|unknown| unknown.cast::<IDispatch>().ok())
            }
        }
    } else {
        None
    }
}

// ── 纯函数映射（均有单测覆盖，不依赖物理光驱） ──

/// IMAPI2 物理介质枚举 → 跨平台统一的展示名称（与 macOS / Linux / GUI 契约一致）
fn media_type_name(media_type: IMAPI_MEDIA_PHYSICAL_TYPE) -> &'static str {
    match media_type {
        IMAPI_MEDIA_TYPE_CDROM => "CD-ROM",
        IMAPI_MEDIA_TYPE_CDR => "CD-R",
        IMAPI_MEDIA_TYPE_CDRW => "CD-RW",
        IMAPI_MEDIA_TYPE_DVDROM => "DVD-ROM",
        IMAPI_MEDIA_TYPE_DVDRAM => "DVD-RAM",
        IMAPI_MEDIA_TYPE_DVDPLUSR => "DVD+R",
        IMAPI_MEDIA_TYPE_DVDPLUSRW => "DVD+RW",
        IMAPI_MEDIA_TYPE_DVDPLUSR_DUALLAYER => "DVD+R DL",
        IMAPI_MEDIA_TYPE_DVDDASHR => "DVD-R",
        IMAPI_MEDIA_TYPE_DVDDASHRW => "DVD-RW",
        IMAPI_MEDIA_TYPE_DVDDASHR_DUALLAYER => "DVD-R DL",
        IMAPI_MEDIA_TYPE_DISK => "DISK",
        IMAPI_MEDIA_TYPE_DVDPLUSRW_DUALLAYER => "DVD+RW DL",
        IMAPI_MEDIA_TYPE_HDDVDROM => "HD DVD-ROM",
        IMAPI_MEDIA_TYPE_HDDVDR => "HD DVD-R",
        IMAPI_MEDIA_TYPE_HDDVDRAM => "HD DVD-RAM",
        IMAPI_MEDIA_TYPE_BDROM => "BD-ROM",
        IMAPI_MEDIA_TYPE_BDR => "BD-R",
        IMAPI_MEDIA_TYPE_BDRE => "BD-RE",
        _ => "",
    }
}

/// IMAPI2 介质状态位 + 空白标志 → `blank` / `appendable` / `full`
fn media_status_from_state(
    state: IMAPI_FORMAT2_DATA_MEDIA_STATE,
    physically_blank: bool,
    heuristically_blank: bool,
) -> &'static str {
    let bits = state.0;
    if (bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_BLANK.0) != 0 || physically_blank {
        return "blank";
    }
    let unwriteable_mask = IMAPI_FORMAT2_DATA_MEDIA_STATE_FINALIZED.0
        | IMAPI_FORMAT2_DATA_MEDIA_STATE_WRITE_PROTECTED.0
        | IMAPI_FORMAT2_DATA_MEDIA_STATE_UNSUPPORTED_MEDIA.0
        | IMAPI_FORMAT2_DATA_MEDIA_STATE_DAMAGED.0
        | IMAPI_FORMAT2_DATA_MEDIA_STATE_ERASE_REQUIRED.0;
    if (bits & unwriteable_mask) != 0 {
        return "full";
    }
    if (bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_APPENDABLE.0) != 0 {
        return "appendable";
    }
    if (bits & IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY.0) != 0 {
        return if heuristically_blank {
            "blank"
        } else {
            "appendable"
        };
    }
    "full"
}

/// 这些 HRESULT 代表光驱里没盘、正在识别或正在换盘（枚举时归为 `no-media`）
fn is_no_media_hresult(code: HRESULT) -> bool {
    code == E_IMAPI_RECORDER_MEDIA_NO_MEDIA
        || code == E_IMAPI_RECORDER_MEDIA_BECOMING_READY
        || code == E_IMAPI_RECORDER_MEDIA_FORMAT_IN_PROGRESS
}

/// 每类光盘 1x 对应的扇区/秒基准速度
fn base_sectors_per_second(media_type: IMAPI_MEDIA_PHYSICAL_TYPE) -> u64 {
    match media_type {
        IMAPI_MEDIA_TYPE_CDROM | IMAPI_MEDIA_TYPE_CDR | IMAPI_MEDIA_TYPE_CDRW => {
            IMAPI_SECTORS_PER_SECOND_AT_1X_CD as u64
        }
        IMAPI_MEDIA_TYPE_BDROM | IMAPI_MEDIA_TYPE_BDR | IMAPI_MEDIA_TYPE_BDRE => {
            IMAPI_SECTORS_PER_SECOND_AT_1X_BD as u64
        }
        IMAPI_MEDIA_TYPE_HDDVDROM | IMAPI_MEDIA_TYPE_HDDVDR | IMAPI_MEDIA_TYPE_HDDVDRAM => {
            IMAPI_SECTORS_PER_SECOND_AT_1X_HD_DVD as u64
        }
        _ => IMAPI_SECTORS_PER_SECOND_AT_1X_DVD as u64,
    }
}

/// 把 `--speed N`（倍速）换算为 `SetWriteSpeed` 所需的扇区/秒，优先对齐光驱上报的支持档位
fn choose_write_speed(
    media_type: IMAPI_MEDIA_PHYSICAL_TYPE,
    requested_multiplier: u64,
    supported_speeds: &[i32],
) -> i32 {
    let target = requested_multiplier.saturating_mul(base_sectors_per_second(media_type));
    let upper_bound =
        target.saturating_mul(SPEED_TOLERANCE_NUMERATOR) / SPEED_TOLERANCE_DENOMINATOR;

    let mut valid: Vec<i32> = supported_speeds
        .iter()
        .copied()
        .filter(|&speed| speed > 0)
        .collect();
    if valid.is_empty() {
        return target.min(i32::MAX as u64) as i32;
    }
    valid.sort_unstable();

    // 优先选不超过请求倍速（含 5% 容差）的最高档位；若请求低于最低档，落到最低档
    if let Some(best_under) = valid
        .iter()
        .copied()
        .filter(|&speed| (speed as u64) <= upper_bound)
        .max()
    {
        best_under
    } else {
        valid[0]
    }
}

/// 刻录阶段枚举 → 中文过程日志文案
fn write_action_label(action: IMAPI_FORMAT2_DATA_WRITE_ACTION) -> Option<&'static str> {
    match action {
        IMAPI_FORMAT2_DATA_WRITE_ACTION_VALIDATING_MEDIA => Some("正在校验光盘介质…"),
        IMAPI_FORMAT2_DATA_WRITE_ACTION_FORMATTING_MEDIA => Some("正在格式化光盘介质…"),
        IMAPI_FORMAT2_DATA_WRITE_ACTION_INITIALIZING_HARDWARE => Some("正在初始化刻录机…"),
        IMAPI_FORMAT2_DATA_WRITE_ACTION_CALIBRATING_POWER => Some("正在校准激光功率…"),
        IMAPI_FORMAT2_DATA_WRITE_ACTION_FINALIZATION => Some("正在封尾并写入区段目录…"),
        IMAPI_FORMAT2_DATA_WRITE_ACTION_VERIFYING => Some("正在校验写入数据…"),
        IMAPI_FORMAT2_DATA_WRITE_ACTION_COMPLETED => Some("激光写入完成"),
        _ => None,
    }
}

/// IMAPI2FS 文件系统标志位 → 可读名称
fn fs_systems_label(systems: FsiFileSystems) -> String {
    let mut names = Vec::new();
    if (systems.0 & FsiFileSystemISO9660.0) != 0 {
        names.push("ISO9660");
    }
    if (systems.0 & FsiFileSystemJoliet.0) != 0 {
        names.push("Joliet");
    }
    if (systems.0 & FsiFileSystemUDF.0) != 0 {
        names.push("UDF");
    }
    if names.is_empty() {
        "未知文件系统".to_string()
    } else {
        names.join(" + ")
    }
}

/// 把 IMAPI2 / IMAPI2FS 的 HRESULT 翻译成清晰中文错误文案
fn format_imapi_error(context: &str, err: &windows::core::Error) -> String {
    if let Some(friendly) = translate_imapi_hresult(err.code()) {
        return friendly.to_string();
    }
    let detail = err.message();
    let hex_code = err.code().0 as u32;
    if detail.is_empty() {
        format!("{context}: 0x{hex_code:08X}")
    } else {
        format!("{context}: {detail} (0x{hex_code:08X})")
    }
}

fn translate_imapi_hresult(code: HRESULT) -> Option<&'static str> {
    if code == E_IMAPI_REQUEST_CANCELLED {
        Some(cancel::CANCEL_MESSAGE)
    } else if code == E_IMAPI_RECORDER_MEDIA_NO_MEDIA {
        Some("光驱里没有放入光盘")
    } else if code == E_IMAPI_RECORDER_MEDIA_INCOMPATIBLE {
        Some("光盘介质与当前刻录机不兼容")
    } else if code == E_IMAPI_RECORDER_MEDIA_UPSIDE_DOWN {
        Some("光盘放反了或无法识别")
    } else if code == E_IMAPI_RECORDER_MEDIA_BECOMING_READY {
        Some("光驱正在识别光盘，请稍候重试")
    } else if code == E_IMAPI_RECORDER_MEDIA_BUSY {
        Some("光驱正忙，请稍候重试")
    } else if code == E_IMAPI_RECORDER_MEDIA_WRITE_PROTECTED {
        Some("光盘已写保护或已封盘，无法写入")
    } else if code == E_IMAPI_RECORDER_LOCKED {
        Some("刻录机正被其他程序占用，请关闭占用程序后重试")
    } else if code == E_IMAPI_LOSS_OF_STREAMING {
        Some("数据流中断（缓存欠载），刻录失败")
    } else if code == E_IMAPI_DF2DATA_INVALID_MEDIA_STATE {
        Some("光盘当前状态不允许写入（可能已封盘或已写满）")
    } else if code == E_IMAPI_DF2DATA_STREAM_TOO_LARGE
        || code == IMAPI_E_IMAGE_TOO_BIG
        || code == IMAPI_E_IMAGE_SIZE_LIMIT
        || code == IMAPI_E_DATA_TOO_BIG
    {
        Some("要刻录的数据超过光盘剩余容量")
    } else if code == E_IMAPI_DF2DATA_MEDIA_NOT_BLANK {
        Some("光盘不是空白盘（可擦写盘请加 --blank 先擦除，或更换空白光盘）")
    } else if code == E_IMAPI_DF2DATA_MEDIA_NOT_SUPPORTED {
        Some("当前光盘类型不支持数据刻录（可能是只读盘或已封盘）")
    } else if code == E_IMAPI_DF2DATA_RECORDER_NOT_SUPPORTED {
        Some("当前光驱不支持数据刻录（可能是只读光驱）")
    } else if code == E_IMAPI_ERASE_MEDIA_NOT_ERASABLE || code == E_IMAPI_ERASE_MEDIA_NOT_SUPPORTED
    {
        Some("当前光盘介质不可擦除（仅 CD-RW / DVD-RW / BD-RE 等可擦写光盘支持 --blank）")
    } else if code == IMAPI_E_INCOMPATIBLE_PREVIOUS_SESSION {
        Some(
            "这张盘可能是 Windows 类似于 U 盘私有格式，仅支持在 Windows 资源管理器中继续写入，跨系统通用追加请换空白盘用 zpack 刻录",
        )
    } else if code == IMAPI_E_DUP_NAME {
        Some("光盘目录中存在重名条目")
    } else if code == IMAPI_E_WORKING_DIRECTORY_SPACE {
        Some("临时目录磁盘空间不足，请通过 --temp-dir 指定剩余空间更大的目录")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_type_mapping_matches_contract() {
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_CDR), "CD-R");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_CDRW), "CD-RW");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_DVDDASHR), "DVD-R");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_DVDDASHRW), "DVD-RW");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_DVDPLUSR), "DVD+R");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_DVDPLUSRW), "DVD+RW");
        assert_eq!(
            media_type_name(IMAPI_MEDIA_TYPE_DVDPLUSR_DUALLAYER),
            "DVD+R DL"
        );
        assert_eq!(
            media_type_name(IMAPI_MEDIA_TYPE_DVDDASHR_DUALLAYER),
            "DVD-R DL"
        );
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_BDR), "BD-R");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_BDRE), "BD-RE");
        assert_eq!(media_type_name(IMAPI_MEDIA_TYPE_UNKNOWN), "");
    }

    #[test]
    fn media_status_maps_all_states() {
        assert_eq!(
            media_status_from_state(IMAPI_FORMAT2_DATA_MEDIA_STATE_BLANK, true, true),
            "blank"
        );
        assert_eq!(
            media_status_from_state(IMAPI_FORMAT2_DATA_MEDIA_STATE_APPENDABLE, false, false),
            "appendable"
        );
        assert_eq!(
            media_status_from_state(IMAPI_FORMAT2_DATA_MEDIA_STATE_FINALIZED, false, false),
            "full"
        );
        assert_eq!(
            media_status_from_state(IMAPI_FORMAT2_DATA_MEDIA_STATE_ERASE_REQUIRED, false, false),
            "full"
        );
        assert_eq!(
            media_status_from_state(IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY, false, true),
            "blank"
        );
        assert_eq!(
            media_status_from_state(IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY, false, false),
            "appendable"
        );
        assert_eq!(
            media_status_from_state(
                IMAPI_FORMAT2_DATA_MEDIA_STATE(
                    IMAPI_FORMAT2_DATA_MEDIA_STATE_OVERWRITE_ONLY.0
                        | IMAPI_FORMAT2_DATA_MEDIA_STATE_BLANK.0
                ),
                false,
                false
            ),
            "blank"
        );
    }

    #[test]
    fn speed_selection_aligns_to_drive_tiers() {
        let dvd_tiers = [5410, 2705];
        assert_eq!(
            choose_write_speed(IMAPI_MEDIA_TYPE_DVDDASHR, 4, &dvd_tiers),
            2705
        );
        assert_eq!(
            choose_write_speed(IMAPI_MEDIA_TYPE_DVDDASHR, 8, &dvd_tiers),
            5410
        );
        assert_eq!(
            choose_write_speed(IMAPI_MEDIA_TYPE_DVDDASHR, 16, &dvd_tiers),
            5410
        );
        assert_eq!(
            choose_write_speed(IMAPI_MEDIA_TYPE_DVDDASHR, 2, &dvd_tiers),
            2705
        );
        assert_eq!(choose_write_speed(IMAPI_MEDIA_TYPE_CDR, 16, &[]), 16 * 75);
        assert_eq!(choose_write_speed(IMAPI_MEDIA_TYPE_BDR, 4, &[]), 4 * 2195);
    }

    #[test]
    fn hresult_translation_covers_common_imapi_errors() {
        assert_eq!(
            translate_imapi_hresult(E_IMAPI_REQUEST_CANCELLED),
            Some(cancel::CANCEL_MESSAGE)
        );
        assert!(
            translate_imapi_hresult(E_IMAPI_RECORDER_MEDIA_NO_MEDIA)
                .is_some_and(|text| text.contains("没有放入光盘"))
        );
        assert!(
            translate_imapi_hresult(E_IMAPI_DF2DATA_STREAM_TOO_LARGE)
                .is_some_and(|text| text.contains("剩余容量"))
        );
        assert!(
            translate_imapi_hresult(E_IMAPI_ERASE_MEDIA_NOT_ERASABLE)
                .is_some_and(|text| text.contains("--blank"))
        );
        assert_eq!(
            translate_imapi_hresult(HRESULT(0x8000_FFFF_u32 as i32)),
            None
        );
    }

    #[test]
    fn preferred_volume_path_favors_drive_letter_over_volume_guid() {
        let with_guid_first = vec![
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\".to_string(),
            r"F:\".to_string(),
        ];
        assert_eq!(pick_preferred_volume_path(&with_guid_first), r"F:\");

        let guid_only = vec![
            "   ".to_string(),
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\".to_string(),
        ];
        assert_eq!(
            pick_preferred_volume_path(&guid_only),
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\"
        );

        assert_eq!(pick_preferred_volume_path(&[]), "");
    }
}
