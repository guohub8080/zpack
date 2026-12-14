//! iso9660 读取：卷描述符、目录、多区段文件、Joliet 与 Rock Ridge（NM / SL / PX / CE / CL）的解析
//! 都在 atlas-iso9660 里，这里只写它与解压骨架之间的适配。
//!
//! - **结构与 Joliet**：有 Joliet 补充描述符，目录结构和多区段文件就拿 Joliet 树的——hdiutil 造的
//!   镜像里 Rock Ridge 树没有 NM 条目（名字全大写、长名被截、中文文件名变成了 `_.TXT`），Joliet 树
//!   才是完整的一棵。库缺省是 Rock Ridge 优先，优先级写死在 `mount` 里，适配的办法是给它一个屏蔽掉
//!   根目录 `.` 记录里 SP 条目的源，它就改选 Joliet 树。
//! - **双树合并**：符号链接与权限位取主描述符那棵树的 Rock Ridge 条目（两棵树各按自己的名字排序、
//!   顺序对不上，配对规则见 [`pair_children`]）——Joliet 镜像里的符号链接因此保得住（7-Zip 把它们
//!   落成空文件）。
//! - **NM 原名优先**：主树的条目带 Rock Ridge 的 NM 时用 NM 的名字——它是原始名字，Joliet 存不下
//!   的东西在那一层已经被改写（表情符号不在 UCS-2 里、变成 `_`；超过 64 个字符的截短）。Linux
//!   内核、bsdtar、macOS 都是这个口径；只认 Joliet 的读取层（7-Zip、Go 版）读出来的是改写过的名字
//!   （2026-12-10 拿 hadris 造的镜像对照 mac 内核挂载实测）。没有 NM 的（hdiutil）照旧用 Joliet 名。
//! - **只在主树里的符号链接**也收进来：有的写入器不把符号链接写进 Joliet 树，只看 Joliet 会让它
//!   静默丢失。
//! - **hdiutil 镜像的符号链接**：Rock Ridge 的 PX 说它是链接但没有 SL，目标写在文件内容里——
//!   读文件内容当目标。
//! - **截断检测**：库把伸出归档尾的区段截到归档尾，读流因此自己核「读够声明的尺寸」——
//!   镜像被截短时报不完整，不静默解出短文件。
//!
//! 这是 `core/iso.go`（kdomanski/iso9660）的移植，比 Go 多做对的：Joliet 生效（Go 只读主描述符的
//! 树，hdiutil 镜像里中文文件名的文件变成 `ISOFILES/_.TXT`）；符号链接按链接落地（Go 落成空文件
//! 或装着目标路径的普通文件）；多区段文件接起来解全（Go 把各段当重复条目）；镜像被截短时
//! `test` 点名条目、解压报失败并删掉写坏的文件（Go 照解不误、报成功）；`list / test / info` 支持。
//! 归档外的链接目标与 tar / 7z / rar 同一条安全线。

use std::fmt::Display;
use std::sync::{Arc, Mutex};

use atlas_fs_core::error::{CorruptKind, Corruption, Error as AtlasError, IoContext};
use atlas_fs_core::fs::{DirBatch, DirProgress, FileSystem, Metadata, NodeId, NodeKind, Stream};
use atlas_fs_core::io::block::BlockSource;
use atlas_iso9660::Iso;
use atlas_iso9660::rr::{self, Acc, Rr};

use super::common::LogSink;
use super::container::{
    ContainerEntry, ContainerEntryKind, EntryOpener, NameRegistry, decode_container_entry_name,
    directory_listing_name, extract_container_entries,
};
use super::format::Format;
use super::source::{ArchiveSource, RangesReader, read_exact_at};
use super::tarread::is_unsafe_symlink_target;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gostr::GoStr;

/// 第一个卷描述符的位置（16 个 2048 字节的逻辑扇区之后）
const FIRST_DESCRIPTOR_OFFSET: u64 = 16 * 2048;

/// 卷描述符的字节数
const DESCRIPTOR_BYTES: usize = 2048;

/// 最多看这么多个卷描述符
const MAX_DESCRIPTORS: u64 = 64;

/// 主描述符里根目录记录的位置，以及记录里 extent（4 字节）与扩展属性记录数（1 字节）的位置
const ROOT_RECORD_OFFSET: usize = 156;
const ROOT_EXTENT_OFFSET: usize = ROOT_RECORD_OFFSET + 2;
const ROOT_XAR_OFFSET: usize = ROOT_RECORD_OFFSET + 6;

/// 描述符里逻辑块尺寸（2 字节）与 Joliet 转义序列（3 字节）的位置
const BLOCK_SIZE_OFFSET: usize = 128;
const JOLIET_ESCAPE_OFFSET: usize = 88;

/// Joliet 补充描述符的转义序列（UCS-2 的三级）
const JOLIET_ESCAPES: [&[u8]; 3] = [b"%/@", b"%/C", b"%/E"];

/// 不带系统使用区的目录记录：名字是 `.`、长 1（奇数，不补齐），系统使用区从第 34 字节开始
const DOT_RECORD_BYTES: usize = 34;

/// 目录记录里长度（1 字节）、名字长度（1 字节）与名字起点的位置
const RECORD_LENGTH_INDEX: usize = 0;
const RECORD_NAME_LENGTH_INDEX: usize = 32;
const RECORD_NAME_INDEX: usize = 33;

/// 目录树最深走到多少层（Rock Ridge 的深目录重定位没有层数上限）
const MAX_TREE_DEPTH: usize = 256;

/// 链接目标写在文件内容里时最多读多少
const LINK_TARGET_MAX_BYTES: u64 = 64 * 1024;

/// 读目录时一次列出多少条
const CHILD_BATCH: usize = 256;

/// 解压并行度上限
const EXTRACT_MAX_WORKERS: usize = 32;

/// 缺省权限位 / 从 Rock Ridge 的 PX 里取权限位
const DEFAULT_FILE_MODE: u32 = 0o644;
const PERMISSION_BITS: u32 = 0o777;

/// 给库报的逻辑扇区尺寸（库要求 512–65536 间的 2 的幂，这里不做扇区换算）
const REPORTED_SECTOR_BYTES: u32 = 512;

/// 读到源尾还不满的文案
const TRUNCATED_DETAIL: &str = "iso 归档不完整（文件被截断）";

/// 库报「越界」错误时给卷尺寸这个上限起的名字（目录区 / 文件的区段指到卷之外）
const VOLUME_SIZE_LIMIT: &str = "volume size";

/// `core/iso.go` 的错误前缀：「无法读取 iso 归档: <细节>」
fn iso_error(detail: impl Display) -> EngineError {
    EngineError::Message(format!("无法读取 iso 归档: {detail}"))
}

/// 库的错误 → 中文要点
fn atlas_detail(atlas_err: AtlasError) -> String {
    match atlas_err {
        AtlasError::OutOfBounds { .. } => TRUNCATED_DETAIL.to_string(),
        // 目录区 / 文件的区段指到卷之外、结构读不满：镜像被截短了
        AtlasError::Corrupt(Corruption {
            kind:
                CorruptKind::OutOfRange {
                    limit_name: VOLUME_SIZE_LIMIT,
                    ..
                }
                | CorruptKind::Truncated { .. },
            ..
        }) => TRUNCATED_DETAIL.to_string(),
        AtlasError::Corrupt(corruption) => format!("数据损坏（{}）", corruption.structure),
        AtlasError::Unsupported(what) => format!("暂不支持 {what}"),
        AtlasError::Io { source, .. } => format!("读取失败（{source}）"),
        other_err => format!("归档损坏（{other_err}）"),
    }
}

fn node_metadata(tree: &Iso, node: NodeId) -> Result<Metadata, EngineError> {
    tree.metadata(node)
        .map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))
}

/// 小端 16 / 32 位
fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// 卷描述符预扫：有没有 Joliet 补充描述符、根目录 `.` 记录的位置、主描述符声明的逻辑块大小
struct DescriptorScan {
    has_joliet: bool,
    dot_record_offset: u64,
    block_bytes: u64,
}

fn scan_descriptors(source: &mut ArchiveSource) -> Result<DescriptorScan, EngineError> {
    let mut descriptor = [0u8; DESCRIPTOR_BYTES];
    let mut has_joliet = false;
    let mut dot_record_offset = None;
    let mut block_bytes = DESCRIPTOR_BYTES as u64;
    for descriptor_idx in 0..MAX_DESCRIPTORS {
        let at = FIRST_DESCRIPTOR_OFFSET + descriptor_idx * DESCRIPTOR_BYTES as u64;
        // 第一个描述符就读不满：镜像在魔数之后被截断
        if read_exact_at(source, &mut descriptor, at).is_err() {
            if descriptor_idx == 0 {
                return Err(iso_error(TRUNCATED_DETAIL));
            }
            break;
        }
        if &descriptor[1..6] != b"CD001" {
            if descriptor_idx == 0 {
                return Err(iso_error("魔数不符"));
            }
            break;
        }
        match descriptor[0] {
            // 主描述符：只认第一个（有的盘写了两个）
            1 if dot_record_offset.is_none() => {
                block_bytes = u64::from(u16_at(&descriptor, BLOCK_SIZE_OFFSET)).max(1);
                let root_extent = u64::from(u32_at(&descriptor, ROOT_EXTENT_OFFSET))
                    + u64::from(descriptor[ROOT_XAR_OFFSET]);
                dot_record_offset = Some(root_extent * block_bytes + DOT_RECORD_BYTES as u64);
            }
            2 if JOLIET_ESCAPES
                .contains(&&descriptor[JOLIET_ESCAPE_OFFSET..JOLIET_ESCAPE_OFFSET + 3]) =>
            {
                has_joliet = true;
            }
            255 => break,
            _ => {}
        }
    }
    let Some(dot_record_offset) = dot_record_offset else {
        return Err(iso_error("找不到主卷描述符"));
    };
    Ok(DescriptorScan {
        has_joliet,
        dot_record_offset,
        block_bytes,
    })
}

/// 给库用的按偏移读源：包一条归档源（读取要 `&mut`，加锁）
struct LockedSource {
    source: Mutex<ArchiveSource>,
    size: u64,
}

impl BlockSource for LockedSource {
    fn len(&self) -> u64 {
        self.size
    }

    fn sector_size(&self) -> u32 {
        REPORTED_SECTOR_BYTES
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), AtlasError> {
        let length = buf.len() as u64;
        let mut source = self
            .source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut filled = 0usize;
        while filled < buf.len() {
            match source.read_at(&mut buf[filled..], offset + filled as u64) {
                Ok(0) => {
                    return Err(AtlasError::OutOfBounds {
                        offset,
                        len: length,
                        size: self.size,
                    });
                }
                Ok(read_len) => filled += read_len,
                Err(io_err) => {
                    return Err(AtlasError::io(
                        IoContext::Read {
                            offset,
                            len: length,
                        },
                        io_err,
                    ));
                }
            }
        }
        Ok(())
    }
}

/// 屏蔽根目录 `.` 记录里的 SP 条目：库靠它判断有没有 Rock Ridge，看不到就改选 Joliet 树
struct RockRidgeMasked {
    inner: Arc<dyn BlockSource>,
    sp_offset: Option<u64>,
}

impl BlockSource for RockRidgeMasked {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn sector_size(&self) -> u32 {
        self.inner.sector_size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), AtlasError> {
        self.inner.read_at(offset, buf)?;
        if let Some(sp_offset) = self.sp_offset
            && offset <= sp_offset
            && let Some(sp_index) = sp_offset
                .checked_sub(offset)
                .and_then(|distance| usize::try_from(distance).ok())
            && buf.get(sp_index..sp_index + 2) == Some(b"SP")
        {
            buf[sp_index..sp_index + 2].fill(0);
        }
        Ok(())
    }
}

/// 预扫得到的一个条目
enum IsoEntryKind {
    Directory,
    /// 普通文件：各区段在归档里的（偏移, 长度），以及总长
    File {
        extents: Vec<(u64, u64)>,
        size: u64,
    },
    /// 符号链接：目标
    Link {
        target: GoStr,
    },
}

/// 预扫得到的一个条目
struct IsoEntry {
    path: GoStr,
    file_mode: u32,
    kind: IsoEntryKind,
}

/// 目录里的一项
struct Child {
    name: String,
    kind: NodeKind,
    size: Option<u64>,
    node: NodeId,
    /// 普通文件第一个区段在归档里的位置与长度（目录、链接、空文件没有）
    extent_head: Option<(u64, u64)>,
}

/// 两棵树的子项配对：名字树（Joliet）的每一项对应信息树（主描述符）里的第几项。
/// 两棵树各按自己的名字排序，序号对不上（hdiutil 镜像里顺序完全不同），所以：
/// ① 普通文件按数据区段配（同一份数据两棵树指向同一个位置）；② 名字完全相同；
/// ③ 忽略大小写相同；④ 主树的名字被 ISO 9660 截短时，只认唯一的前缀匹配。
/// 目录只与目录配；文件与链接可以互配（Joliet 树里链接是普通文件）。
/// 四轮都只认唯一的命中，对不上就不配——没有 Rock Ridge 信息的条目按普通文件落地
fn pair_children(children: &[Child], siblings: &[Child]) -> Vec<Option<usize>> {
    let compatible = |child: &Child, sibling: &Child| {
        (sibling.kind == NodeKind::Directory) == (child.kind == NodeKind::Directory)
    };
    let mut pairing: Vec<Option<usize>> = vec![None; children.len()];
    let mut taken = vec![false; siblings.len()];
    let pair_by = |pairing: &mut Vec<Option<usize>>,
                   taken: &mut Vec<bool>,
                   rule: &dyn Fn(&Child, &Child) -> bool| {
        for (child_idx, child) in children.iter().enumerate() {
            if pairing[child_idx].is_some() {
                continue;
            }
            let hits: Vec<usize> = siblings
                .iter()
                .enumerate()
                .filter(|(sibling_idx, sibling)| {
                    !taken[*sibling_idx] && compatible(child, sibling) && rule(child, sibling)
                })
                .map(|(sibling_idx, _)| sibling_idx)
                .collect();
            if let [only_hit] = hits[..] {
                pairing[child_idx] = Some(only_hit);
                taken[only_hit] = true;
            }
        }
    };
    pair_by(&mut pairing, &mut taken, &|child, sibling| {
        child.extent_head.is_some() && child.extent_head == sibling.extent_head
    });
    pair_by(&mut pairing, &mut taken, &|child, sibling| {
        child.name == sibling.name
    });
    pair_by(&mut pairing, &mut taken, &|child, sibling| {
        child.name.eq_ignore_ascii_case(&sibling.name)
    });
    pair_by(&mut pairing, &mut taken, &|child, sibling| {
        sibling.name.len() < child.name.len()
            && child
                .name
                .to_ascii_lowercase()
                .starts_with(&sibling.name.to_ascii_lowercase())
    });
    pairing
}

/// 配对出来的 Rock Ridge 信息：是不是链接、链接目标、权限位
struct RrInfo {
    is_link: bool,
    link_target: Option<String>,
    file_mode: u32,
}

impl RrInfo {
    fn of(metadata: &Metadata) -> Self {
        let file_mode = metadata.owner.map_or(DEFAULT_FILE_MODE, |owner| {
            u32::from(owner.mode) & PERMISSION_BITS
        });
        RrInfo {
            is_link: metadata.kind == NodeKind::Symlink,
            link_target: metadata.link_target.clone(),
            file_mode: if file_mode == 0 {
                DEFAULT_FILE_MODE
            } else {
                file_mode
            },
        }
    }
}

/// 镜像内的一条路径：根下的条目就是名字本身
fn child_path(prefix: &GoStr, name: &GoStr) -> GoStr {
    if prefix.as_bytes().is_empty() {
        name.clone()
    } else {
        prefix.join(name)
    }
}

/// 读出归档树：`tree` 给目录结构与多区段文件；有 `info_tree` 时（结构来自 Joliet 树），链接、
/// 权限位与 NM 原名取主树里对应的 Rock Ridge 条目
struct TreeWalker<'a> {
    tree: &'a Iso,
    info_tree: Option<&'a Iso>,
    entries: Vec<IsoEntry>,
    /// 镜像本体（读主树的原始目录记录，看有没有 NM）
    raw: Arc<dyn BlockSource>,
    /// 主描述符声明的逻辑块大小（续接区 `CE` 的位置按它换算）
    block_bytes: u64,
}

impl TreeWalker<'_> {
    /// 列出一个目录的全部子项（`.`、`..` 与续段记录库已经跳过）
    fn list_children(tree: &Iso, dir: NodeId) -> Result<Vec<Child>, EngineError> {
        let mut stream = tree
            .read_dir(dir)
            .map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))?;
        let mut batch = DirBatch::new();
        let mut children = Vec::new();
        loop {
            let progress = stream
                .next_batch(&mut batch, CHILD_BATCH)
                .map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))?;
            for entry in batch.iter() {
                children.push(Child {
                    name: entry.name.to_owned(),
                    kind: entry.kind,
                    size: entry.size,
                    node: entry.node,
                    extent_head: tree
                        .extents(entry.node, Stream::Data)
                        .ok()
                        .and_then(|extents| {
                            extents.first().map(|extent| (extent.offset, extent.len))
                        }),
                });
            }
            batch.clear();
            if let DirProgress::Done = progress {
                return Ok(children);
            }
        }
    }

    /// 读一个目录：`info_dir` 是信息树里与 `dir` 对应的那个目录
    fn walk_dir(
        &mut self,
        dir: NodeId,
        info_dir: Option<NodeId>,
        prefix: &GoStr,
        depth: usize,
    ) -> Result<(), EngineError> {
        if depth > MAX_TREE_DEPTH {
            return Err(iso_error(format!(
                "目录层级超过 {MAX_TREE_DEPTH} 层: {}",
                prefix.lossy_text()
            )));
        }
        let children = Self::list_children(self.tree, dir)?;
        let (info_tree, siblings, pairing) = match (self.info_tree, info_dir) {
            (Some(info_tree), Some(info_dir)) => {
                let siblings = Self::list_children(info_tree, info_dir)?;
                let pairing = pair_children(&children, &siblings);
                (Some(info_tree), Some(siblings), pairing)
            }
            _ => (None, None, vec![None; children.len()]),
        };
        let mut sibling_taken = vec![false; siblings.as_ref().map_or(0, Vec::len)];
        for sibling_idx in pairing.iter().flatten() {
            sibling_taken[*sibling_idx] = true;
        }
        for (child_idx, child) in children.iter().enumerate() {
            let paired = pairing[child_idx]
                .zip(siblings.as_ref())
                .map(|(sibling_idx, siblings)| &siblings[sibling_idx]);
            let name = match (paired, info_tree) {
                // 两棵树叫法不一样：主树这条带 NM 就是原名（Joliet 那边是被改写过的）
                (Some(sibling), Some(_))
                    if sibling.name != child.name
                        && record_has_alternate_name(
                            self.raw.as_ref(),
                            self.block_bytes,
                            sibling.node,
                        ) =>
                {
                    sibling.name.clone()
                }
                _ => child.name.clone(),
            };
            let path = child_path(prefix, &GoStr::from_utf8(name));
            let own_info = RrInfo::of(&node_metadata(self.tree, child.node)?);
            let info = match (info_tree, paired) {
                (Some(info_tree), Some(sibling)) => {
                    RrInfo::of(&node_metadata(info_tree, sibling.node)?)
                }
                _ => own_info,
            };
            if child.kind == NodeKind::Directory {
                self.entries.push(IsoEntry {
                    path: path.clone(),
                    file_mode: 0,
                    kind: IsoEntryKind::Directory,
                });
                self.walk_dir(
                    child.node,
                    paired.map(|sibling| sibling.node),
                    &path,
                    depth + 1,
                )?;
                continue;
            }
            if info.is_link {
                let target = match info.link_target {
                    Some(target) => GoStr::from_utf8(target),
                    // 没有 SL 条目的链接（hdiutil 镜像）：目标就是文件内容
                    None => Self::read_link_target(self.tree, child.node, &path)?,
                };
                self.push_link(path, target);
                continue;
            }
            let extents = self
                .tree
                .extents(child.node, Stream::Data)
                .map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))?;
            self.entries.push(IsoEntry {
                path,
                file_mode: info.file_mode,
                kind: IsoEntryKind::File {
                    extents: extents
                        .iter()
                        .map(|extent| (extent.offset, extent.len))
                        .collect(),
                    size: child.size.unwrap_or(0),
                },
            });
        }
        // 只在主树里有的符号链接（有的写入器不把符号链接写进 Joliet 树）：不收就静默丢了。
        // 别的主树独有条目不收——配对没对上的空文件会在这里再出现一次
        let (Some(info_tree), Some(siblings)) = (info_tree, siblings.as_ref()) else {
            return Ok(());
        };
        for (sibling_idx, sibling) in siblings.iter().enumerate() {
            if sibling_taken[sibling_idx] || sibling.kind != NodeKind::Symlink {
                continue;
            }
            let path = child_path(prefix, &GoStr::from_utf8(sibling.name.clone()));
            let info = RrInfo::of(&node_metadata(info_tree, sibling.node)?);
            let target = match info.link_target {
                Some(target) => GoStr::from_utf8(target),
                None => Self::read_link_target(info_tree, sibling.node, &path)?,
            };
            self.push_link(path, target);
        }
        Ok(())
    }

    fn push_link(&mut self, path: GoStr, target: GoStr) {
        self.entries.push(IsoEntry {
            path,
            file_mode: DEFAULT_FILE_MODE,
            kind: IsoEntryKind::Link { target },
        });
    }

    /// 读文件内容当链接目标（到第一个 NUL 为止）
    fn read_link_target(tree: &Iso, node: NodeId, path: &GoStr) -> Result<GoStr, EngineError> {
        let content = tree
            .open(node, Stream::Data)
            .map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))?;
        if content.len() > LINK_TARGET_MAX_BYTES {
            return Err(iso_error(format!(
                "符号链接的目标过长（{} 字节）: {}",
                content.len(),
                path.lossy_text()
            )));
        }
        let content_len = content.len() as usize;
        let mut bytes = vec![0u8; content_len];
        content
            .read_at(0, &mut bytes)
            .map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))?;
        Ok(GoStr::from_bytes(
            bytes.split(|&byte| byte == 0).next().unwrap_or_default(),
        ))
    }
}

/// 主树的这条目录记录带不带 Rock Ridge 的 NM（原名）。库只给出最终的名字——有 NM 是 NM，
/// 没有是 ISO 9660 的标识符，分不出是哪一种——所以要读原始记录的系统使用区（续接区 `CE` 也跟过去；
/// 解析用库自己的 `rr::scan`）。读不出来一律按「没有」算：无非是退回 Joliet 的名字
fn record_has_alternate_name(raw: &dyn BlockSource, block_bytes: u64, node: NodeId) -> bool {
    let mut head = [0u8; DOT_RECORD_BYTES];
    if raw.read_at(node.0, &mut head).is_err() {
        return false;
    }
    let record_len = usize::from(head[RECORD_LENGTH_INDEX]);
    if record_len < DOT_RECORD_BYTES {
        return false;
    }
    let mut record = vec![0u8; record_len];
    if raw.read_at(node.0, &mut record).is_err() {
        return false;
    }
    let name_len = usize::from(record[RECORD_NAME_LENGTH_INDEX]);
    // 名字占偶数字节时后面有一个对齐字节，系统使用区从它之后开始
    let begin = RECORD_NAME_INDEX + name_len + usize::from(name_len % 2 == 0);
    let Some(area) = record.get(begin..) else {
        return false;
    };
    let mut info = Rr::default();
    let mut pieces = Acc::default();
    let mut next = rr::scan(area, &mut info, &mut pieces);
    for _ in 0..rr::MAX_CE {
        let Some(continuation) = next else {
            break;
        };
        let Some(at) = u64::from(continuation.block)
            .checked_mul(block_bytes)
            .and_then(|block| block.checked_add(u64::from(continuation.offset)))
        else {
            break;
        };
        let (Ok(len), false) = (usize::try_from(continuation.len), continuation.len == 0) else {
            break;
        };
        let mut carried = vec![0u8; len];
        if raw.read_at(at, &mut carried).is_err() {
            break;
        }
        next = rr::scan(&carried, &mut info, &mut pieces);
    }
    pieces.finish(&mut info);
    info.name.is_some()
}

/// 打开镜像并读出整棵树
fn collect_entries(source: &ArchiveSource) -> Result<Vec<IsoEntry>, EngineError> {
    let mut stream = source.open_stream()?;
    let scan = scan_descriptors(&mut stream)?;
    let size = source.size();
    let base: Arc<dyn BlockSource> = Arc::new(LockedSource {
        source: Mutex::new(stream),
        size,
    });
    let mount = |source: Arc<dyn BlockSource>| {
        atlas_iso9660::mount(source).map_err(|atlas_err| iso_error(atlas_detail(atlas_err)))
    };
    let (tree, info_tree) = if scan.has_joliet {
        let joliet = mount(Arc::new(RockRidgeMasked {
            inner: Arc::clone(&base),
            sp_offset: Some(scan.dot_record_offset),
        }))?;
        let primary = mount(Arc::clone(&base))?;
        (joliet, Some(primary))
    } else {
        (mount(Arc::clone(&base))?, None)
    };
    let mut walker = TreeWalker {
        tree: &tree,
        info_tree: info_tree.as_ref(),
        entries: Vec::new(),
        raw: Arc::clone(&base),
        block_bytes: scan.block_bytes,
    };
    let info_root = info_tree.as_ref().map(|primary| primary.root());
    walker.walk_dir(tree.root(), info_root, &GoStr::default(), 0)?;
    Ok(walker.entries)
}

/// 文件数据的开读流闭包（每次各开一条流，按区段读；读不够声明的尺寸即报不完整）
fn extents_opener(archive_path: &str, extents: &[(u64, u64)], size: u64) -> EntryOpener {
    let archive_path = archive_path.to_string();
    let extents = extents.to_vec();
    Arc::new(move || {
        let source = ArchiveSource::open_extract_source(&archive_path)?;
        Ok(Box::new(RangesReader::new(
            source,
            extents.clone(),
            size,
            TRUNCATED_DETAIL,
        )) as Box<dyn std::io::Read + Send>)
    })
}

/// 预扫全验：名字解码 / 路径安全 / 重名拒绝 → 条目清单
fn plan_iso_entries(
    archive_path: &str,
    iso_entries: &[IsoEntry],
    log: Option<&LogSink>,
) -> Result<Vec<ContainerEntry>, EngineError> {
    let mut registry = NameRegistry::new();
    let mut entries = Vec::with_capacity(iso_entries.len());
    for iso_entry in iso_entries {
        let raw_name = iso_entry.path.clone();
        let Some(clean_name) = decode_container_entry_name(&iso_entry.path, log)? else {
            continue;
        };
        let entry = match &iso_entry.kind {
            IsoEntryKind::Directory => {
                registry.register(&clean_name, ContainerEntryKind::Dir)?;
                ContainerEntry::dir(raw_name, clean_name)
            }
            IsoEntryKind::Link { target } => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                if is_unsafe_symlink_target(&clean_name, target) {
                    return Err(format!(
                        "归档含不安全符号链接: {} -> {}",
                        clean_name.lossy_text(),
                        target.lossy_text()
                    )
                    .into());
                }
                ContainerEntry::symlink(raw_name, clean_name, target.clone())
            }
            IsoEntryKind::File { extents, size } => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                let mut entry = ContainerEntry::file(
                    raw_name,
                    clean_name,
                    iso_entry.file_mode,
                    extents_opener(archive_path, extents, *size),
                );
                entry.size = *size;
                entry
            }
        };
        entries.push(entry);
    }
    Ok(entries)
}

/// iso 解压入口：打开 → 预扫全验 → 智能解压定根 → 线程池解出
pub fn extract_iso(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let iso_entries = collect_entries(source)?;
    let entries = plan_iso_entries(&source.display_path, &iso_entries, log.as_ref())?;
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS);
    extract_container_entries(source, options, entries, worker_count, log)
}

/// iso 完整性校验：目录树读得出、每个文件的区段都在归档里（格式没有校验和，截断的镜像在这里
/// 露出来）。头都读不出（伪头 / 截断）同样是判定失败而不是 error_info
pub fn test_iso(source: &ArchiveSource) -> Result<TestReport, EngineError> {
    let iso_entries = match collect_entries(source) {
        Ok(collected) => collected,
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::Iso.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let size = source.size();
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    for iso_entry in &iso_entries {
        if let IsoEntryKind::File {
            extents,
            size: file_size,
        } = &iso_entry.kind
        {
            // 库把伸出归档尾的区段截到归档尾：截短了就是镜像不完整
            let stored: u64 = extents.iter().map(|(_, extent_len)| *extent_len).sum();
            if stored < *file_size || extents.iter().any(|(offset, _)| *offset >= size) {
                failures.push(format!(
                    "数据校验失败: {}: {TRUNCATED_DETAIL}",
                    iso_entry.path.lossy_text()
                ));
                continue;
            }
        }
        if !matches!(iso_entry.kind, IsoEntryKind::Directory) {
            tested_entries += 1;
        }
    }
    Ok(TestReport {
        format: Format::Iso.name(),
        tested_entries,
        failures,
    })
}

/// 列出镜像内容（不解压）：目录补尾斜杠；链接的尺寸是目标的长度
pub fn list_iso(source: &ArchiveSource) -> Result<ArchiveListing, EngineError> {
    let iso_entries = collect_entries(source)?;
    let entries = iso_entries
        .iter()
        .map(|iso_entry| {
            let is_dir = matches!(iso_entry.kind, IsoEntryKind::Directory);
            let size = match &iso_entry.kind {
                IsoEntryKind::Directory => 0,
                IsoEntryKind::File { size, .. } => *size as i64,
                IsoEntryKind::Link { target } => target.len() as i64,
            };
            ArchiveEntry {
                name: directory_listing_name(&iso_entry.path, is_dir),
                size,
                compressed_size: 0,
                is_dir,
                encrypted: false,
            }
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::Iso,
        comment: GoStr::default(),
        entries,
    })
}
