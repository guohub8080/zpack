//! 测试夹具：用 wim-format 的镜像构建器造 wim——目录树、多镜像、硬链接、重解析点。
//! 符号链接 / 目录联接的重解析数据按 Windows 的 REPARSE_DATA_BUFFER 手拼（库不写这种数据）。

use wim_format::Compression;
use wim_format::ParseError;
use wim_format::image_build::{ImageBuilder, NewImage};
use wim_format::metadata_write::{OwnedDentry, OwnedMetadata, OwnedStream};
use wim_format::repack::WriteOptions;

/// 文件属性位：普通 / 目录 / 只读 / 重解析点
pub const ATTRIBUTE_NORMAL: u32 = 0x0080;
pub const ATTRIBUTE_DIRECTORY: u32 = 0x0010;
pub const ATTRIBUTE_READONLY: u32 = 0x0001;
pub const ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// 重解析点标签：目录联接 / 符号链接
pub const REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// 符号链接标志：目标是相对路径（不带这个标志就是绝对的）
pub const SYMLINK_FLAG_RELATIVE: u32 = 1;

/// 安全描述符表里唯一的一条（一个 Everybody 允许访问的空 DACL 项，取自 wim-format 的示例）
const SECURITY_DESCRIPTOR_BYTES: [u8; 20] = {
    let mut descriptor = [0u8; 20];
    // 头部一个字节是修订号 1
    descriptor[0] = 1;
    // 控制位 0x8004（小端）：DACL 存在
    descriptor[2] = 4;
    descriptor[3] = 0x80;
    descriptor
};

/// 名字的 UTF-16LE 字节
pub fn utf16_name(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// 普通文件
pub fn file_dentry(name: &str, attributes: u32, main_hash: [u8; 20]) -> OwnedDentry {
    let mut dentry = OwnedDentry::new(utf16_name(name), attributes);
    dentry.main_hash = main_hash;
    dentry
}

/// 目录（子节点用下标引用，调用方按先序排好）
pub fn dir_dentry(name: &str, children: Vec<usize>) -> OwnedDentry {
    let mut dentry = OwnedDentry::new(utf16_name(name), ATTRIBUTE_DIRECTORY);
    dentry.children = children;
    dentry
}

/// 镜像的根目录（名字为空）
pub fn root_dentry(children: Vec<usize>) -> OwnedDentry {
    dir_dentry("", children)
}

/// 硬链接别名：与原文件同一个硬链接组号、同一份数据
pub fn hard_link_dentry(name: &str, original: &OwnedDentry, group_id: u64) -> OwnedDentry {
    let mut dentry = OwnedDentry::new(utf16_name(name), original.attributes);
    dentry.main_hash = original.main_hash;
    dentry.inode_union = group_id;
    dentry
}

/// 符号链接的重解析数据流。wim 里只存 REPARSE_DATA_BUFFER 头（标签 + 长度 + 保留）之后的
/// 部分：名字偏移表 + 标志 + 路径缓冲（UTF-16 的替换名在前、显示名在后）
pub fn symlink_reparse_data(target: &str, relative: bool) -> Vec<u8> {
    let substitute = utf16_name(target);
    let display = utf16_name(target);
    let mut data = Vec::with_capacity(12 + substitute.len() + display.len());
    data.extend_from_slice(&0u16.to_le_bytes()); // 替换名偏移
    data.extend_from_slice(&(substitute.len() as u16).to_le_bytes());
    data.extend_from_slice(&(substitute.len() as u16).to_le_bytes()); // 显示名偏移
    data.extend_from_slice(&(display.len() as u16).to_le_bytes());
    let flags = if relative { SYMLINK_FLAG_RELATIVE } else { 0 };
    data.extend_from_slice(&flags.to_le_bytes());
    data.extend_from_slice(&substitute);
    data.extend_from_slice(&display);
    data
}

/// 目录联接的重解析数据流：名字偏移表 + 路径缓冲（目标恒为绝对路径）
pub fn junction_reparse_data(target: &str) -> Vec<u8> {
    let substitute = utf16_name(target);
    let display = utf16_name(target);
    let mut data = Vec::with_capacity(8 + substitute.len() + display.len());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&(substitute.len() as u16).to_le_bytes());
    data.extend_from_slice(&(substitute.len() as u16).to_le_bytes());
    data.extend_from_slice(&(display.len() as u16).to_le_bytes());
    data.extend_from_slice(&substitute);
    data.extend_from_slice(&display);
    data
}

/// 重解析点条目：inode 联合体低 32 位是标签、位 32–47 是重解析标志。
/// 数据流按真实镜像的布局：先是一个无名的重解析数据流，再是一个无名的空数据流
pub fn reparse_dentry(
    name: &str,
    is_directory: bool,
    tag: u32,
    flags: u16,
    reparse_hash: [u8; 20],
) -> OwnedDentry {
    let mut attributes = ATTRIBUTE_REPARSE_POINT | ATTRIBUTE_NORMAL;
    if is_directory {
        attributes |= ATTRIBUTE_DIRECTORY;
    }
    let mut dentry = OwnedDentry::new(utf16_name(name), attributes);
    dentry.inode_union = u64::from(tag) | (u64::from(flags) << 32);
    dentry.main_hash = reparse_hash;
    dentry.extra_streams.push(OwnedStream::default());
    dentry
}

/// 带命名数据流（ADS）的文件
pub fn ads_dentry(
    name: &str,
    main_hash: [u8; 20],
    ads_name: &str,
    ads_hash: [u8; 20],
) -> OwnedDentry {
    let mut dentry = file_dentry(name, ATTRIBUTE_NORMAL, main_hash);
    dentry.extra_streams.push(OwnedStream {
        hash: ads_hash,
        name: utf16_name(ads_name),
        ..OwnedStream::default()
    });
    dentry
}

/// 一个镜像
pub struct WimImage {
    pub name: Option<String>,
    /// 先序排列的节点，第 0 个是根
    pub nodes: Vec<OwnedDentry>,
}

/// 把一组镜像写成一个 wim（不分割、不带完整性表）。数据块先经构建器登记（拿到 SHA-1），
/// 节点里引用的就是这些哈希
pub fn build_wim(
    compression: Compression,
    chunk_size: u32,
    define_images: impl FnOnce(&mut ImageBuilder) -> Vec<WimImage>,
) -> Result<Vec<u8>, ParseError> {
    let mut builder = ImageBuilder::new([0x43; 16]);
    let images = define_images(&mut builder);
    for image in &images {
        builder.add_image(NewImage {
            metadata: OwnedMetadata {
                security_descriptors: vec![SECURITY_DESCRIPTOR_BYTES.to_vec()],
                nodes: image.nodes.clone(),
            },
            name: image.name.clone(),
            description: None,
            properties: Vec::new(),
        })?;
    }
    builder.write(WriteOptions {
        compression,
        chunk_size,
        integrity: false,
    })
}
