//! rar 读取管线（`core/rar.go` 的读侧与 `core/list.go` 的 rar 部分）。
//!
//! 容器、压缩算法（RAR 1.3–7 的 LZ 系与 PPMd 系、VM 过滤器）、AES 加密、多卷续卷全部由 `rars`
//! 接管（只开读取特性，写入特性不编入——rar 永不写）。这里只写 zpack 自己的编排：
//! 预扫全验（路径安全 / 重名 / 加密明示）→ 智能解压定根 → 两条解出路径。
//!
//! - **随机访问**（非固实的单卷归档）：逐条目开读流，密码表逐文件生效，线程池并行解出
//! - **流式**（固实流 / 多卷 / 加密头）：库从头顺序解一遍，回调给出写流与链接，整档单密码
//!
//! 开档一律先不带密码：带上密码时库会在解析期校验每个加密条目的密码校验值，混合密码的归档
//! （甲文件一个密码、乙文件另一个密码）直接开不了；只有加密头（条目名都在密码后面）才必须带密码开。
//!
//! 与 Go 侧的有意不同（差分用例里逐条标了 skip，见 `verify/diff-go.d/archive-read.txt`）：
//! - 混合密码归档逐文件取密码（Go 只认 `*` 兜底；rar5 下其余文件被静默丢弃还报成功）
//! - 加密条目没密码 = 明确报错；`list` 列出全部条目并标 `encrypted`（Go 把加密条目藏起来）
//! - `test` 逐条解码验校验和（Go 遇到加密条目就跳过仍报通过）
//! - 符号链接按链接落地（Go 落成装着目标路径的普通文件）；硬链接与文件副本拷贝归档内的目标
//!   文件；指向归档外的链接目标拒绝（与 tar 同一条安全线）
//! - 从中间卷解压 / 校验直接报「不是分卷的首卷」（Go 报库的英文原话或「归档为空」）；
//!   跨卷条目的压缩尺寸按各段累加（Go 只报首段）
//! - 列表里目录名补尾斜杠（Go 的 rar 列表不带，与 zip / tar / 7z 不一致）
//! - 老 RAR（RAR 2.9–4.x 没带 Unicode 名字段的）的非 UTF-8 条目名按 GBK 修复后列出（Go 输出
//!   乱码替换符）

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use rars::{
    Archive, ArchiveMember, ArchiveReadOptions, ArchiveReader, AttrSource, Error as RarError,
    ExtractedEntryMeta, ExtractedLink,
};

use super::cancel::{self, CancelAwareReader};
use super::common::{LogSink, clean_entry_name, to_slash_name};
use super::container::{
    ContainerEntry, ContainerEntryKind, EntryOpener, EntryOutcome, EntryTarget, ExtractPlan,
    NameRegistry, archive_password, decode_container_entry_name, directory_listing_name,
    entry_password, run_entry_workers, start_container_extract, summarize_entry_names,
    unverified_encrypted_failure,
};
use super::format::Format;
use super::source::ArchiveSource;
use super::tarread::is_unsafe_symlink_target;
use super::zipread::WRONG_PASSWORD_TEXT;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 非固实归档并行解出的上限：每条读流各占一份解码字典，不像 zip 放到 32
const EXTRACT_MAX_WORKERS: usize = 4;

/// 流式解出时库内解码线程的上限
const MAX_STREAMING_THREADS: usize = 8;

/// rar 的加密方案名（未给密码时的文案用）
const RAR_ENCRYPTION_SCHEME: &str = "rar";

/// RAR5 重定向类型：硬链接 / 文件副本（目标都是归档内的另一个条目）
const REDIRECT_HARD_LINK: u64 = 4;
const REDIRECT_FILE_COPY: u64 = 5;

/// st_mode 的权限位
const PERMISSION_MASK: u64 = 0o777;

/// DOS 属性里的只读位（FILE_ATTRIBUTE_READONLY）
const DOS_READONLY: u64 = 0x1;

/// 回调里塞不进 zpack 的错误类型：先记进共享状态，再给库一个中止信号
const ABORT_SIGNAL: &str = "zpack abort";

/// 「归档已加密（rar）：需要 --password 提供密码」
fn encrypted_needs_password_text() -> String {
    format!("归档已加密（{RAR_ENCRYPTION_SCHEME}）：需要 --password 提供密码")
}

/// 库的错误 → zpack 对外文案（库的 Display 是英文原话，不透出）
fn describe_rar_error(rar_err: &RarError) -> String {
    match rar_err.root_cause() {
        RarError::NeedPassword => encrypted_needs_password_text(),
        // 加密层的错误分不清密码错还是数据坏，按密码错的文案报
        RarError::WrongPasswordOrCorruptData
        | RarError::Rar20Crypto(_)
        | RarError::Rar30Crypto(_)
        | RarError::Rar50Crypto(_) => WRONG_PASSWORD_TEXT.to_string(),
        RarError::CrcMismatch { .. }
        | RarError::Crc32Mismatch { .. }
        | RarError::HashMismatch { .. } => "数据损坏（校验和不符）".to_string(),
        RarError::TooShort | RarError::MemberCutShort { .. } => {
            "rar 归档不完整（数据被截断）".to_string()
        }
        RarError::UnsupportedSignature => "文件头不是 rar 格式".to_string(),
        RarError::UnsupportedVersion(version) => format!("暂不支持的 rar 版本: {version}"),
        RarError::UnsupportedCompression { method, .. } => {
            format!("暂不支持的 rar 压缩算法（方法 {method}）")
        }
        RarError::UnsupportedEncryption { .. } => "暂不支持的 rar 加密方式".to_string(),
        RarError::UnsupportedFeature { feature, .. } => match feature {
            feature if feature.contains("compression algorithm") => {
                "暂不支持的 rar 压缩算法版本".to_string()
            }
            feature if feature.contains("KDF") => "暂不支持的 rar 密钥派生参数".to_string(),
            feature if feature.contains("hash type") => {
                "暂不支持的 rar 校验算法（未知哈希类型）".to_string()
            }
            feature if feature.contains("encryption") || feature.contains("encrypted") => {
                "暂不支持的 rar 加密方式".to_string()
            }
            feature if feature.contains("redirection") => "暂不支持的 rar 链接类型".to_string(),
            feature if feature.contains("recovery") => "恢复记录相关特性暂不支持".to_string(),
            _ => "暂不支持的 rar 特性".to_string(),
        },
        RarError::FeatureDisabled { feature } => format!("暂不支持的 rar 特性: {feature}"),
        RarError::Rar3VmProgramRefused => {
            "暂不支持的 rar 特性: 自定义 RAR3 虚拟机过滤器".to_string()
        }
        RarError::MissingVolume => "分卷缺失".to_string(),
        RarError::VolumeOutOfOrder => "分卷顺序不对".to_string(),
        // 库的细节是英文短句，只取要点：分卷接不上 / 其余一律归档头损坏
        RarError::InvalidHeader(detail)
            if detail.contains("volume") || detail.contains("split") =>
        {
            "分卷的归档头损坏（各卷接不上）".to_string()
        }
        RarError::InvalidHeader(_) => "归档头损坏".to_string(),
        RarError::MemberEndedEarly { declared, decoded } => {
            format!("条目数据不完整（声明 {declared} 字节，解出 {decoded} 字节）")
        }
        RarError::MemberRanPastDeclaredSize { .. } => {
            "条目解出的数据超出声明尺寸（归档已损坏）".to_string()
        }
        RarError::SolidHistoryLost | RarError::BrokenSolidChain => {
            "固实流的历史数据损坏".to_string()
        }
        RarError::Io(io_err) => match io_err.kind {
            io::ErrorKind::UnexpectedEof => "rar 归档不完整（数据被截断）".to_string(),
            _ => format!("读取归档失败: {}", io_err.message),
        },
        RarError::Codec(_) | RarError::Rar3Recovery(_) | RarError::Rar5Recovery(_) => {
            "数据损坏（解码失败）".to_string()
        }
        _ => "rar 归档已损坏".to_string(),
    }
}

/// 条目读流上的 io 错误 → 对外文案：库里把 rar 错误包在 io::Error 里，拆出来按上面的规则报
fn describe_rar_io_error(io_err: &io::Error) -> String {
    match io_err
        .get_ref()
        .and_then(|inner_err| inner_err.downcast_ref::<RarError>())
    {
        Some(rar_err) => describe_rar_error(rar_err),
        None => super::stream::describe_stream_error(io_err),
    }
}

/// 给库的中止信号（zpack 自己的错误另存在共享状态）
fn abort_error() -> RarError {
    io::Error::other(ABORT_SIGNAL).into()
}

/// 回调里的取消检查点
fn streaming_cancel_check() -> rars::Result<()> {
    if cancel::is_cancel_requested() {
        return Err(abort_error());
    }
    Ok(())
}

/// 读选项：空密码 = 不带密码
fn password_options(password: &str) -> ArchiveReadOptions<'_> {
    if password.is_empty() {
        ArchiveReadOptions::new()
    } else {
        ArchiveReadOptions::with_password(password.as_bytes())
    }
}

/// 条目的归档内名字：反斜杠归一成 `/`（RAR 在 Windows 上按 `\` 存）
fn member_raw_name(member: &ArchiveMember) -> GoStr {
    GoStr::from_bytes(to_slash_name(&GoStr::from_bytes(member.meta.name.clone())))
}

/// 落盘权限位：Unix 来源取 st_mode 的权限位；其余只读位给 0444，不然 0644
fn member_file_mode(member: &ArchiveMember) -> u32 {
    match member.meta.attr_source() {
        AttrSource::Unix => (member.meta.file_attr & PERMISSION_MASK) as u32,
        _ if member.meta.file_attr & DOS_READONLY != 0 => 0o444,
        _ => 0o644,
    }
}

/// 是否要走流式：固实流 / 多卷 / 加密头都只能整档单密码从头顺序解
fn needs_streaming(rar_set: &RarSet) -> bool {
    rar_set.solid || rar_set.volumes.len() > 1 || rar_set.header_encrypted
}

/// 打开的 rar 归档：单卷，或首卷加后续各卷
struct RarSet {
    volumes: Vec<Archive>,
    /// 逻辑条目（跨卷的续接段已并进首段）
    members: Vec<ArchiveMember>,
    /// 固实流：条目间共享解码历史，只能从头顺序解
    solid: bool,
    /// 加密头：条目名都在密码后面
    header_encrypted: bool,
    /// 用户指向的不是首卷：这里放首卷的路径（提示用）
    first_volume_path: Option<String>,
}

impl RarSet {
    /// 解压根目录的命名依据：.001 拼接的分卷归档按剥掉 `.001` 的内层名算
    fn volume_base_path(source: &ArchiveSource) -> String {
        super::source::strip_split_suffix(&source.display_path)
    }
}

/// 首卷的路径提示：文件名是 `名字.partNN.rar` 就按名字换成第一卷；别的命名（`名字.rar`→`名字.r00`）
/// 问库——头里的首卷标记不可靠（WinRAR 3.00 给每一卷都打首卷标记）
fn first_volume_hint(first: &Archive, base_path: &str) -> String {
    const VOLUME_MARKER: &str = ".part";
    const FIRST_VOLUME_NUMBER: &str = "01";

    let file_name = gopath::base(base_path);
    let lower_name = file_name.to_lowercase();
    if let Some(marker_offset) = lower_name.rfind(VOLUME_MARKER) {
        let digits = &lower_name[marker_offset + VOLUME_MARKER.len()..];
        let digit_count = digits
            .bytes()
            .take_while(|digit_byte| digit_byte.is_ascii_digit())
            .count();
        let is_part_named = digit_count >= 2 && digits[digit_count..].eq_ignore_ascii_case(".rar");
        if is_part_named {
            let directory_prefix = &base_path[..base_path.len() - file_name.len()];
            let first_digits = format!("{}{FIRST_VOLUME_NUMBER}", "0".repeat(digit_count - 2));
            let marker_end = marker_offset + VOLUME_MARKER.len();
            return format!(
                "{directory_prefix}{}{first_digits}.rar",
                &file_name[..marker_end]
            );
        }
    }
    first
        .volume_path(Path::new(base_path), 0)
        .map(|first_path| first_path.to_string_lossy().into_owned())
        .unwrap_or_else(|| base_path.to_string())
}

/// 首卷之后的各卷：按 rar 的分卷命名（`名字.partNN.rar` / `名字.rar`→`名字.r00`）逐卷打开，
/// 直到某卷声明后面没有卷；声明有下一卷却找不到文件即报缺卷
fn open_following_volumes(
    first: &Archive,
    first_path: &str,
    password: &str,
) -> Result<Vec<Archive>, EngineError> {
    let mut volumes = Vec::new();
    let mut next_index = 1usize;
    loop {
        // None = 头里没说还有没有下一卷（RAR 1.3 的分卷、没写结束块的卷）：有文件就接着开
        let expects_next = match volumes.last().unwrap_or(first).has_next_volume() {
            Some(false) => break,
            next_flag => next_flag == Some(true),
        };
        let Some(next_path) = first.volume_path(Path::new(first_path), next_index) else {
            break;
        };
        if !next_path.is_file() {
            if expects_next {
                return Err(format!("无法读取 rar 归档: 分卷缺失: {}", next_path.display()).into());
            }
            break;
        }
        let next_path_text = next_path.to_string_lossy().into_owned();
        let opened = ArchiveReader::read_path_with_options(&next_path, password_options(password))
            .map_err(|rar_err| {
                EngineError::Message(format!(
                    "无法读取 rar 归档分卷 {next_path_text}: {}",
                    describe_rar_error(&rar_err)
                ))
            })?;
        volumes.push(opened);
        next_index += 1;
    }
    Ok(volumes)
}

/// 开档：先不带密码；加密头再带密码重开。多卷归档把后续各卷一并打开
fn open_rar_set(source: &ArchiveSource, password: &str) -> Result<RarSet, EngineError> {
    let open_without_password =
        ArchiveReader::read_reader_with_options(source.open_stream()?, ArchiveReadOptions::new());
    let (first, header_encrypted) = match open_without_password {
        Ok(archive) => (archive, false),
        Err(rar_err) if rar_err.kind() == rars::ErrorKind::PasswordRequired => {
            if password.is_empty() {
                return Err(
                    format!("无法读取 rar 归档: {}", encrypted_needs_password_text()).into(),
                );
            }
            let reopened = ArchiveReader::read_reader_with_options(
                source.open_stream()?,
                password_options(password),
            )
            .map_err(|rar_err| {
                EngineError::Message(format!(
                    "无法读取 rar 归档: {}",
                    describe_rar_error(&rar_err)
                ))
            })?;
            (reopened, true)
        }
        Err(rar_err) => {
            return Err(format!("无法读取 rar 归档: {}", describe_rar_error(&rar_err)).into());
        }
    };

    let base_path = RarSet::volume_base_path(source);
    // 用户指向的是中间某卷：只列出这一卷自己的条目，解压 / 校验由调用方报错
    if first.is_first_volume() == Some(false) {
        let own_members: Vec<ArchiveMember> = first
            .members()
            .filter(|member| !member.meta.is_split_before)
            .collect();
        let first_volume_path = first_volume_hint(&first, &base_path);
        return Ok(RarSet {
            volumes: vec![first],
            members: own_members,
            solid: false,
            header_encrypted,
            first_volume_path: Some(first_volume_path),
        });
    }

    let following = open_following_volumes(&first, &base_path, password)?;
    let mut volumes = Vec::with_capacity(following.len() + 1);
    volumes.push(first);
    volumes.extend(following);
    // 多卷：续接段并进首段，得到跨卷的逻辑条目
    let members = if volumes.len() == 1 {
        volumes[0].members().collect()
    } else {
        rars::volume_members(&volumes).map_err(|rar_err| {
            EngineError::Message(format!(
                "无法读取 rar 归档: {}",
                describe_rar_error(&rar_err)
            ))
        })?
    };
    let solid = volumes[0].has_solid_flag() || members.iter().any(ArchiveMember::is_solid);
    Ok(RarSet {
        volumes,
        members,
        solid,
        header_encrypted,
        first_volume_path: None,
    })
}

/// 解压 / 校验只认首卷：中间卷开头就是上一个文件的下半截，没有头可读
fn require_first_volume(rar_set: &RarSet) -> Result<(), EngineError> {
    match &rar_set.first_volume_path {
        Some(first_path) => Err(format!("这不是分卷的首卷: 请从首卷 {first_path} 开始").into()),
        None => Ok(()),
    }
}

/// 预扫时认定的成员落地方式
#[derive(Clone)]
enum MemberKind {
    Directory,
    File,
    /// 符号链接：RAR5 重定向在头里给目标；RAR4 老式链接的目标写在条目数据里，解出时才知道
    Symlink(Option<GoStr>),
    /// 硬链接 / 文件副本：目标是归档内另一个条目
    Copy(GoStr),
}

/// 预扫结果
struct RarPlan {
    /// 全部要落地的条目（含硬链接拷贝）
    entries: Vec<ContainerEntry>,
    /// 主体条目的下标（进线程池或流式回调）
    main_indexes: Vec<usize>,
    /// 硬链接 / 文件副本条目的下标（主体解完后拷贝）
    copy_indexes: Vec<usize>,
    /// 成员名 → 条目下标（流式模式的回调只给名字）
    entry_of_member_name: HashMap<Vec<u8>, usize>,
    /// 没密码可解的加密条目名
    unverified_names: Vec<GoStr>,
    /// 硬链接拷贝的开读流用的解压根目录（定根之后才填）
    root_cell: Arc<OnceLock<OsString>>,
}

impl RarPlan {
    /// 这一条是否有数据可验：带读流的文件条目才算（目录、没有数据区的链接、
    /// 没密码的加密条目都不算）
    fn is_verifiable(&self, entry_index: usize) -> bool {
        let entry = &self.entries[entry_index];
        matches!(
            entry.kind,
            ContainerEntryKind::File | ContainerEntryKind::SymlinkPayload
        ) && !self.unverified_names.contains(&entry.raw_name)
    }

    /// 报错时点名用的条目名
    fn raw_name(&self, entry_index: usize) -> GoStr {
        self.entries[entry_index].raw_name.clone()
    }
}

/// 硬链接 / 文件副本的开读流：打开归档内已解出的目标文件
fn extracted_file_opener(root_cell: Arc<OnceLock<OsString>>, target_name: GoStr) -> EntryOpener {
    Arc::new(move || {
        let target_path =
            Path::new(root_cell.get().expect("解压根目录已定")).join(target_name.to_os_string());
        let target_file = File::open(&target_path)
            .map_err(|_| format!("硬链接目标未解出: {}", target_path.to_string_lossy()))?;
        Ok(Box::new(target_file) as Box<dyn Read + Send>)
    })
}

/// 条目的开读流：每次开一条从头解码的新读流（固实归档不走这条路）
fn member_opener(archive: Arc<Archive>, member_index: usize, password: String) -> EntryOpener {
    Arc::new(move || {
        let reader = archive
            .open_member(member_index, password_options(&password))
            .map_err(|rar_err| describe_rar_error(&rar_err))?;
        Ok(Box::new(MemberStream { inner: reader }) as Box<dyn Read + Send>)
    })
}

/// 条目读流：io 错误在源头换成 zpack 文案
struct MemberStream {
    inner: rars::MemberReader,
}

impl Read for MemberStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner
            .read(buf)
            .map_err(|io_err| io::Error::other(describe_rar_io_error(&io_err)))
    }
}

/// 预扫：名字解码 / 路径安全 / 重名 / 加密识别 / 链接分类（先全验后动工）。
/// `per_entry_password` = 随机访问模式，每个条目按密码表各取各的密码；流式模式整档单密码
fn plan_rar_entries(
    members: &[ArchiveMember],
    archive: Arc<Archive>,
    options: &ExtractOptions,
    log: Option<&LogSink>,
    per_entry_password: bool,
) -> Result<RarPlan, EngineError> {
    let streaming_password =
        archive_password(&options.password, options.password_resolver.as_ref());
    let mut plan = RarPlan {
        entries: Vec::with_capacity(members.len()),
        main_indexes: Vec::new(),
        copy_indexes: Vec::new(),
        entry_of_member_name: HashMap::with_capacity(members.len()),
        unverified_names: Vec::new(),
        root_cell: Arc::default(),
    };
    let mut registry = NameRegistry::new();
    // 硬链接 / 文件副本：(条目下标, 目标名)——主体条目见全了才好核对目标在不在归档内
    let mut pending_copy_targets: Vec<(usize, GoStr)> = Vec::new();

    for (member_index, member) in members.iter().enumerate() {
        let meta = &member.meta;
        let raw_name = member_raw_name(member);
        let Some(clean_name) = decode_container_entry_name(&raw_name, log)? else {
            continue;
        };
        let redirection = member.readable_redirection().map(|redirection| {
            (
                redirection.redirection_type,
                GoStr::from_bytes(to_slash_name(&GoStr::from_bytes(
                    redirection.target_name.clone(),
                ))),
            )
        });
        let kind = if meta.is_directory {
            MemberKind::Directory
        } else if let Some((redirect_type, target)) = redirection {
            match redirect_type {
                REDIRECT_HARD_LINK | REDIRECT_FILE_COPY => MemberKind::Copy(target),
                // 其余几种都是符号链接（Unix 符号链接 / Windows 符号链接 / 目录联接）
                _ => MemberKind::Symlink(Some(target)),
            }
        } else if meta.is_redirection {
            // 不认识的重定向：没有可落地的本体，跳过
            if let Some(log) = log {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("跳过不支持的 rar 重定向条目: {}", raw_name.lossy_text()),
                );
            }
            continue;
        } else if rars::output_links::is_legacy_symlink_member(meta) {
            MemberKind::Symlink(None)
        } else {
            MemberKind::File
        };

        let member_password = if per_entry_password {
            entry_password(&raw_name, options)
        } else {
            streaming_password.clone()
        };
        if meta.is_encrypted && member_password.is_empty() {
            plan.unverified_names.push(raw_name.clone());
        }

        let mut entry = match &kind {
            MemberKind::Directory => ContainerEntry::dir(raw_name.clone(), clean_name.clone()),
            MemberKind::File => ContainerEntry::file(
                raw_name.clone(),
                clean_name.clone(),
                member_file_mode(member),
                member_opener(Arc::clone(&archive), member_index, member_password.clone()),
            ),
            // RAR4 老式符号链接：目标写在条目数据里。随机访问模式读完数据再换成链接；
            // 流式模式库在链接回调里给目标，这里先留空
            MemberKind::Symlink(None) if per_entry_password => ContainerEntry::symlink_payload(
                raw_name.clone(),
                clean_name.clone(),
                member_file_mode(member),
                member_opener(Arc::clone(&archive), member_index, member_password.clone()),
            ),
            MemberKind::Symlink(None) => {
                ContainerEntry::symlink(raw_name.clone(), clean_name.clone(), GoStr::default())
            }
            MemberKind::Symlink(Some(target)) => {
                if is_unsafe_symlink_target(&clean_name, target) {
                    return Err(format!(
                        "归档含不安全符号链接: {} -> {}",
                        clean_name.lossy_text(),
                        target.lossy_text()
                    )
                    .into());
                }
                ContainerEntry::symlink(raw_name.clone(), clean_name.clone(), target.clone())
            }
            MemberKind::Copy(target) => ContainerEntry::file(
                raw_name.clone(),
                clean_name.clone(),
                member_file_mode(member),
                extracted_file_opener(Arc::clone(&plan.root_cell), clean_entry_name(target)),
            ),
        };
        entry.size = meta.unpacked_size;
        entry.compressed_size = meta.packed_size;
        entry.encrypted = meta.is_encrypted;
        entry.modified = member
            .times()
            .ok()
            .and_then(|times| times.modified)
            .and_then(|stamp| SystemTime::try_from(stamp).ok());

        let entry_kind = match &kind {
            MemberKind::Directory => ContainerEntryKind::Dir,
            MemberKind::File | MemberKind::Copy(_) => ContainerEntryKind::File,
            MemberKind::Symlink(_) => ContainerEntryKind::Symlink,
        };
        registry.register(&clean_name, entry_kind)?;

        let entry_index = plan.entries.len();
        if let MemberKind::Copy(target) = &kind {
            pending_copy_targets.push((entry_index, target.clone()));
            plan.copy_indexes.push(entry_index);
        } else {
            plan.main_indexes.push(entry_index);
        }
        plan.entry_of_member_name
            .insert(meta.name.clone(), entry_index);
        plan.entries.push(entry);
    }

    // 硬链接 / 文件副本的目标必须是归档内的普通文件
    for (entry_index, target) in &pending_copy_targets {
        let clean_target = clean_entry_name(target);
        let target_is_file = plan.main_indexes.iter().any(|&main_index| {
            let main_entry = &plan.entries[main_index];
            main_entry.kind == ContainerEntryKind::File && main_entry.clean_name == clean_target
        });
        if !target_is_file {
            return Err(format!(
                "硬链接目标不在归档内: {} -> {}",
                plan.entries[*entry_index].raw_name.lossy_text(),
                target.lossy_text()
            )
            .into());
        }
    }
    Ok(plan)
}

/// 硬链接 / 文件副本落地（主体解完之后）：按条目逐个拷贝
fn extract_copy_entries(extract_plan: &ExtractPlan, rar_plan: &RarPlan) {
    for &entry_index in &rar_plan.copy_indexes {
        if extract_plan.stopped() {
            return;
        }
        let entry = &rar_plan.entries[entry_index];
        match extract_plan.extract_entry(entry) {
            Ok(outcome) => extract_plan.note_outcome(entry, outcome),
            Err(entry_err) => {
                extract_plan.fail_entry(entry, entry_err);
                return;
            }
        }
    }
}

/// 解压根目录填给硬链接拷贝的开读流
fn settle_copy_root(extract_plan: &ExtractPlan, rar_plan: &RarPlan) {
    let _ = rar_plan
        .root_cell
        .set(OsString::from(extract_plan.absolute_root.as_str()));
}

/// 随机访问解出：主体条目进线程池，硬链接拷贝收尾
fn extract_random_access(
    rar_plan: RarPlan,
    options: &ExtractOptions,
    source: &ArchiveSource,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let (extract_plan, mut progress_stop) =
        start_container_extract(source, options, &rar_plan.entries, log)?;
    settle_copy_root(&extract_plan, &rar_plan);
    let main_entries: Vec<ContainerEntry> = rar_plan
        .main_indexes
        .iter()
        .map(|&entry_index| rar_plan.entries[entry_index].clone())
        .collect();
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS);
    run_entry_workers(&extract_plan, &main_entries, worker_count);
    extract_copy_entries(&extract_plan, &rar_plan);
    progress_stop.stop();
    extract_plan.finish()
}

/// 流式解出的目标文件：库在验完一条后 flush（此刻计进度）；没验完就丢弃 = 这一条没解出来，
/// 删掉写了一半的文件（取消时保留）
struct MemberTargetWriter {
    target_file: File,
    target_path: OsString,
    entry: ContainerEntry,
    /// 验完的回执（进度）
    verified: Arc<dyn Fn(&ContainerEntry) + Send + Sync>,
    /// flush 只报一次进度
    reported: bool,
}

impl MemberTargetWriter {
    fn new(
        target_file: File,
        target_path: OsString,
        entry: ContainerEntry,
        verified: Arc<dyn Fn(&ContainerEntry) + Send + Sync>,
    ) -> Self {
        MemberTargetWriter {
            target_file,
            target_path,
            entry,
            verified,
            reported: false,
        }
    }
}

impl Write for MemberTargetWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.target_file
            .write_all(buf)
            .map_err(|write_err| self.path_error(&write_err))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.target_file
            .flush()
            .map_err(|flush_err| self.path_error(&flush_err))?;
        if !self.reported {
            self.reported = true;
            super::writeout::apply_modified_time(&self.target_file, self.entry.modified);
            (self.verified)(&self.entry);
        }
        Ok(())
    }
}

impl MemberTargetWriter {
    /// 写侧的错误带路径（`write <路径>: <原因>`）
    fn path_error(&self, io_err: &io::Error) -> io::Error {
        io::Error::other(gopath::go_path_error_os("write", &self.target_path, io_err))
    }
}

impl Drop for MemberTargetWriter {
    fn drop(&mut self) {
        if !self.reported && !cancel::is_cancel_requested() {
            let _ = std::fs::remove_file(&self.target_path);
        }
    }
}

/// 流式解出的共享状态（库的两个回调之间传递；回调都在调用线程上）
struct StreamingState {
    extract_plan: Arc<ExtractPlan>,
    entries: Vec<ContainerEntry>,
    entry_of_member_name: HashMap<Vec<u8>, usize>,
    /// 最近开始处理的条目（库报错不带条目名时点名用）
    current_entry: RefCell<Option<usize>>,
    /// zpack 自己在回调里记下的首个错误
    failure: RefCell<Option<EngineError>>,
}

impl StreamingState {
    /// 库的回调按名字找回预扫时的条目；预扫时跳过的条目（不认识的重定向等）返回 None
    fn entry_index_of(&self, meta: &ExtractedEntryMeta) -> Option<usize> {
        self.entry_of_member_name.get(&meta.name).copied()
    }

    /// 回调里出错：记下首错，并给库中止信号
    fn fail<T>(&self, failure_err: EngineError) -> rars::Result<T> {
        let mut failure = self.failure.borrow_mut();
        if failure.is_none() {
            *failure = Some(failure_err);
        }
        Err(abort_error())
    }
}

/// 流式解出：目录先落地，库从头顺序解一遍（文件给写流、链接给目标），硬链接拷贝收尾
fn extract_streaming(
    rar_set: &RarSet,
    options: &ExtractOptions,
    rar_plan: RarPlan,
    source: &ArchiveSource,
    log: Logger,
    password: &str,
) -> Result<ExtractStats, EngineError> {
    let (extract_plan, mut progress_stop) =
        start_container_extract(source, options, &rar_plan.entries, log)?;
    settle_copy_root(&extract_plan, &rar_plan);

    // 第一阶段：目录条目不需要解码，直接落地
    let mut aborted = false;
    for &entry_index in &rar_plan.main_indexes {
        let entry = &rar_plan.entries[entry_index];
        if !entry.is_dir() {
            continue;
        }
        match extract_plan.extract_entry(entry) {
            Ok(outcome) => extract_plan.note_outcome(entry, outcome),
            Err(entry_err) => {
                extract_plan.fail_entry(entry, entry_err);
                aborted = true;
                break;
            }
        }
    }

    if !aborted {
        let state = StreamingState {
            extract_plan: Arc::clone(&extract_plan),
            entries: rar_plan.entries.clone(),
            entry_of_member_name: rar_plan.entry_of_member_name.clone(),
            current_entry: RefCell::new(None),
            failure: RefCell::new(None),
        };
        let verified: Arc<dyn Fn(&ContainerEntry) + Send + Sync> = {
            let extract_plan = Arc::clone(&extract_plan);
            Arc::new(move |entry: &ContainerEntry| {
                extract_plan.note_outcome(entry, EntryOutcome::Extracted);
            })
        };
        let open_entry = |meta: &ExtractedEntryMeta| -> rars::Result<Box<dyn Write>> {
            streaming_cancel_check()?;
            let Some(entry_index) = state.entry_index_of(meta) else {
                // 预扫时跳过的条目：照常读过（固实流后面的文件要它的历史），不落地
                return Ok(Box::new(io::sink()));
            };
            let entry = &state.entries[entry_index];
            *state.current_entry.borrow_mut() = Some(entry_index);
            if entry.is_dir() || entry.kind == ContainerEntryKind::Symlink {
                // 目录已先行落地；RAR4 老式符号链接在链接回调里落地
                return Ok(Box::new(io::sink()));
            }
            // 目标已存在即跳过：数据照常解码丢弃
            match state.extract_plan.open_entry_target(entry) {
                Ok(EntryTarget::File(target_file)) => Ok(Box::new(MemberTargetWriter::new(
                    target_file,
                    state.extract_plan.target_path(entry),
                    entry.clone(),
                    Arc::clone(&verified),
                ))),
                Ok(EntryTarget::Skipped) => {
                    state
                        .extract_plan
                        .note_outcome(entry, EntryOutcome::Skipped);
                    Ok(Box::new(io::sink()))
                }
                Ok(EntryTarget::Directory) | Ok(EntryTarget::LinkCreated) => {
                    Ok(Box::new(io::sink()))
                }
                Err(entry_err) => state.fail(extract_plan.wrap_entry_failure(entry, entry_err)),
            }
        };
        let take_link = |meta: &ExtractedEntryMeta, link: ExtractedLink<'_>| -> rars::Result<()> {
            streaming_cancel_check()?;
            let Some(entry_index) = state.entry_index_of(meta) else {
                return Ok(());
            };
            let entry = &state.entries[entry_index];
            *state.current_entry.borrow_mut() = Some(entry_index);
            if entry.kind != ContainerEntryKind::Symlink {
                return Ok(());
            }
            let mut link_entry = entry.clone();
            if link_entry.link_target.is_empty() {
                // RAR4 老式符号链接：目标此刻才知道，逃出解压根目录即拒
                let link_target =
                    GoStr::from_bytes(to_slash_name(&GoStr::from_bytes(link.target().to_vec())));
                if is_unsafe_symlink_target(&entry.clean_name, &link_target) {
                    return state.fail(
                        format!(
                            "归档含不安全符号链接: {} -> {}",
                            entry.clean_name.lossy_text(),
                            link_target.lossy_text()
                        )
                        .into(),
                    );
                }
                link_entry.link_target = link_target;
            }
            match state.extract_plan.extract_entry(&link_entry) {
                Ok(outcome) => {
                    state.extract_plan.note_outcome(entry, outcome);
                    Ok(())
                }
                Err(entry_err) => state.fail(extract_plan.wrap_entry_failure(entry, entry_err)),
            }
        };

        // 第二阶段：库顺序解一遍（独立条目库内可并行解码，回调仍按归档顺序到达）
        let read_options =
            password_options(password).with_threads(options.jobs.clamp(1, MAX_STREAMING_THREADS));
        let stream_result = if rar_set.volumes.len() > 1 {
            rars::extract_volumes_with_links(&rar_set.volumes, read_options, open_entry, take_link)
        } else {
            rar_set.volumes[0].extract_with_links(read_options, open_entry, take_link)
        };
        if let Err(rar_err) = stream_result {
            if cancel::is_cancel_requested() {
                extract_plan.fail(EngineError::Cancelled);
            } else if let Some(recorded) = state.failure.borrow_mut().take() {
                extract_plan.fail(recorded);
            } else {
                // 库自己的错：带条目名的点名条目，不带的说整档
                let failing_index = rar_err
                    .entry_context()
                    .and_then(|(name, _operation)| state.entry_of_member_name.get(name).copied())
                    .or_else(|| state.current_entry.borrow().as_ref().copied());
                match failing_index {
                    Some(entry_index) => {
                        let entry = &state.entries[entry_index];
                        extract_plan
                            .fail_entry(entry, EngineError::Message(describe_rar_error(&rar_err)));
                    }
                    None => extract_plan.fail(EngineError::Message(describe_rar_error(&rar_err))),
                }
            }
        }
    }

    // 第三阶段：硬链接 / 文件副本从归档内已解出的目标文件拷贝
    extract_copy_entries(&extract_plan, &rar_plan);
    progress_stop.stop();
    extract_plan.finish()
}

/// rar 解压入口：开档 → 首卷检查 → 预扫全验 → 智能解压定根 → 随机访问或流式解出
pub fn extract_rar(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let archive_password = archive_password(&options.password, options.password_resolver.as_ref());
    let rar_set = open_rar_set(source, &archive_password)?;
    require_first_volume(&rar_set)?;
    let per_entry_password = !needs_streaming(&rar_set);
    let archive = Arc::new(rar_set.volumes[0].clone());
    let plan = plan_rar_entries(
        &rar_set.members,
        archive,
        options,
        log.as_ref(),
        per_entry_password,
    )?;
    if !plan.unverified_names.is_empty() {
        return Err(encrypted_needs_password_text().into());
    }
    if per_entry_password {
        extract_random_access(plan, options, source, log)
    } else {
        extract_streaming(&rar_set, options, plan, source, log, &archive_password)
    }
}

/// 随机访问校验：逐条开读流读到尾（库在读尽时验校验和），各条目用各自的密码，不写盘
fn test_random_access(rar_plan: &RarPlan, tested_entries: &mut i64, failures: &mut Vec<String>) {
    for &entry_index in &rar_plan.main_indexes {
        if cancel::is_cancel_requested() {
            return;
        }
        if !rar_plan.is_verifiable(entry_index) {
            continue;
        }
        let entry = &rar_plan.entries[entry_index];
        let Some(opener) = entry.opener.as_ref() else {
            continue;
        };
        let failure_text = match opener() {
            Err(open_err) => Some(open_err),
            Ok(mut reader) => {
                let mut cancel_aware = CancelAwareReader::new(reader.as_mut());
                match cancel::drain(&mut cancel_aware) {
                    Ok(_) => None,
                    Err(copy_err) if cancel::is_cancel_error(&copy_err) => {
                        return;
                    }
                    Err(copy_err) => Some(describe_rar_io_error(&copy_err)),
                }
            }
        };
        match failure_text {
            None => *tested_entries += 1,
            Some(text) => failures.push(format!(
                "CRC 校验失败: {}: {text}",
                entry.raw_name.lossy_text()
            )),
        }
    }
}

/// 流式校验：库整档解一遍丢弃输出（逐条验校验和），整档单密码，不写盘
fn test_streaming(
    rar_set: &RarSet,
    rar_plan: &RarPlan,
    password: &str,
    tested_entries: &mut i64,
    failures: &mut Vec<String>,
) -> Result<(), EngineError> {
    // 回调报出已经走到的条目（在验它之前）；只有走完的才算校验过
    let mut visited: Vec<usize> = Vec::new();
    let record = |meta: &ExtractedEntryMeta| -> rars::Result<()> {
        if cancel::is_cancel_requested() {
            return Err(abort_error());
        }
        if let Some(entry_index) = rar_plan.entry_of_member_name.get(&meta.name) {
            visited.push(*entry_index);
        }
        Ok(())
    };
    let read_options = password_options(password);
    let result = if rar_set.volumes.len() > 1 {
        rars::test_volumes_with_options_and_callback(&rar_set.volumes, read_options, record)
    } else {
        rar_set.volumes[0].test_with_options_and_callback(read_options, record)
    };
    match result {
        Ok(()) => {
            *tested_entries = visited
                .iter()
                .filter(|&&entry_index| rar_plan.is_verifiable(entry_index))
                .count() as i64;
        }
        Err(rar_err) => {
            if cancel::is_cancel_requested() {
                return Err(EngineError::Cancelled);
            }
            let failing_index = rar_err
                .entry_context()
                .and_then(|(name, _operation)| rar_plan.entry_of_member_name.get(name).copied())
                .or_else(|| visited.last().copied());
            // 出错那一条之前走到的才算校验过
            let reached_count = match failing_index {
                Some(failing) => visited
                    .iter()
                    .take_while(|&&entry_index| entry_index != failing)
                    .count(),
                None => visited.len(),
            };
            let reached: Vec<usize> = visited[..reached_count]
                .iter()
                .copied()
                .filter(|&entry_index| rar_plan.is_verifiable(entry_index))
                .collect();
            *tested_entries = reached.len() as i64;
            // 没密码的加密条目已计入「加密条目未校验」，这里不重复点名
            if failing_index.is_some_and(|entry_index| rar_plan.is_verifiable(entry_index)) {
                failures.push(format!(
                    "CRC 校验失败: {}: {}",
                    rar_plan
                        .raw_name(failing_index.expect("上面刚判过有值"))
                        .lossy_text(),
                    describe_rar_error(&rar_err)
                ));
            }
            // 出错之后没轮到的条目（固实流断了，后面的都解不了）：一并报未校验
            let unreached: Vec<GoStr> = rar_plan
                .main_indexes
                .iter()
                .copied()
                .filter(|&entry_index| {
                    rar_plan.is_verifiable(entry_index)
                        && !reached.contains(&entry_index)
                        && failing_index != Some(entry_index)
                })
                .map(|entry_index| rar_plan.raw_name(entry_index))
                .collect();
            if !unreached.is_empty() {
                failures.push(format!(
                    "校验中断，其后 {} 个条目未校验: {}",
                    unreached.len(),
                    summarize_entry_names(&unreached)
                ));
            }
        }
    }
    Ok(())
}

/// rar 完整性校验：逐条解码验校验和，不写盘。没给密码的加密条目无法校验，计入失败明细；
/// 头都读不出（加密头没密码 / 伪头）同样是判定失败而不是 error_info
pub fn test_rar(source: &ArchiveSource, password: &str) -> Result<TestReport, EngineError> {
    let rar_set = match open_rar_set(source, password) {
        Ok(opened) => opened,
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::Rar.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    if let Err(EngineError::Message(not_first)) = require_first_volume(&rar_set) {
        return Ok(TestReport {
            format: Format::Rar.name(),
            tested_entries: 0,
            failures: vec![not_first],
        });
    }
    let options = ExtractOptions {
        archive_path: source.display_path.clone(),
        output_dir: String::new(),
        force: false,
        jobs: 1,
        password: password.to_string(),
        password_resolver: None,
        temp_dir: String::new(),
    };
    let per_entry_password = !needs_streaming(&rar_set);
    let archive = Arc::new(rar_set.volumes[0].clone());
    let plan = plan_rar_entries(
        &rar_set.members,
        archive,
        &options,
        None,
        per_entry_password,
    )?;
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    if !plan.unverified_names.is_empty() {
        failures.push(unverified_encrypted_failure(
            &plan.unverified_names,
            RAR_ENCRYPTION_SCHEME,
        ));
    }
    if per_entry_password {
        test_random_access(&plan, &mut tested_entries, &mut failures);
    } else {
        test_streaming(
            &rar_set,
            &plan,
            password,
            &mut tested_entries,
            &mut failures,
        )?;
    }
    Ok(TestReport {
        format: Format::Rar.name(),
        tested_entries,
        failures,
    })
}

/// 列出 rar 内容（不解压）：名字原样列出（目录补尾斜杠），压缩尺寸是打包后的字节数；
/// 多卷归档列出跨卷并好的逻辑条目；加密头档案要密码才列得出
pub fn list_rar(source: &ArchiveSource, password: &str) -> Result<ArchiveListing, EngineError> {
    let rar_set = open_rar_set(source, password)?;
    let entries = rar_set
        .members
        .iter()
        .map(|member| {
            let raw_name = member_raw_name(member);
            let (decoded_name, _) =
                super::common::decode_entry_name(&raw_name, member.name_is_unicode());
            ArchiveEntry {
                name: directory_listing_name(&decoded_name, member.meta.is_directory),
                size: member.meta.unpacked_size as i64,
                compressed_size: member.meta.packed_size as i64,
                is_dir: member.meta.is_directory,
                encrypted: member.meta.is_encrypted,
            }
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::Rar,
        comment: GoStr::default(),
        entries,
    })
}
