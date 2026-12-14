//! 测试夹具：手拼 iso9660 镜像——主描述符、Joliet 补充描述符、目录区、Rock Ridge 的
//! SP / PX / NM / SL 条目、多区段文件。真实工具（bsdtar、hdiutil）造不出来的形态靠它回环验证。

/// 逻辑块的字节数
const BLOCK_BYTES: usize = 2048;

/// 系统区占 16 个块，第一个卷描述符在第 16 块
const FIRST_DESCRIPTOR_BLOCK: u32 = 16;

/// 目录记录最长 255 字节
const RECORD_MAX_BYTES: usize = 255;

/// 目录项的标记位：目录 / 文件还有下一段
const FLAG_DIRECTORY: u8 = 0x02;
const FLAG_MORE_EXTENTS: u8 = 0x80;

/// Joliet 的转义序列（UCS-2 第三级）
const JOLIET_ESCAPE: &[u8; 3] = b"%/E";

/// 镜像里的一项
#[derive(Clone)]
pub enum IsoEntrySpec {
    File {
        name: String,
        data: Vec<u8>,
        mode: u32,
    },
    Dir(IsoDirSpec),
    Link {
        name: String,
        target: String,
    },
}

/// 镜像里的一个目录（根目录的名字不用）
#[derive(Clone)]
pub struct IsoDirSpec {
    pub name: String,
    pub entries: Vec<IsoEntrySpec>,
}

impl IsoDirSpec {
    /// 一个目录
    pub fn new(name: &str, entries: Vec<IsoEntrySpec>) -> Self {
        IsoDirSpec {
            name: name.to_string(),
            entries,
        }
    }
}

/// 整个镜像的描述
pub struct IsoImageSpec {
    pub volume_id: String,
    /// 写 Joliet 补充描述符（另一套 UTF-16BE 名字的目录区，指向同一份数据）
    pub joliet: bool,
    /// 写 Rock Ridge 条目（SP / PX / NM / SL）
    pub rock_ridge: bool,
    /// 文件数据按这个跨度切成多段（必须是块的整数倍）；`None` = 整个文件一段
    pub extent_bytes: Option<usize>,
    pub root: IsoDirSpec,
}

/// 造一个文件项（权限 644）
pub fn file(name: &str, data: &[u8]) -> IsoEntrySpec {
    IsoEntrySpec::File {
        name: name.to_string(),
        data: data.to_vec(),
        mode: 0o100_644,
    }
}

/// 造一个目录项
pub fn dir(name: &str, entries: Vec<IsoEntrySpec>) -> IsoEntrySpec {
    IsoEntrySpec::Dir(IsoDirSpec::new(name, entries))
}

/// 造一个符号链接项
pub fn link(name: &str, target: &str) -> IsoEntrySpec {
    IsoEntrySpec::Link {
        name: name.to_string(),
        target: target.to_string(),
    }
}

/// 目录区里的一条记录
struct Record {
    extent: u32,
    size: u32,
    flags: u8,
    name: Vec<u8>,
    system_use: Vec<u8>,
}

impl Record {
    fn build(&self) -> Vec<u8> {
        let mut record = Vec::with_capacity(34 + self.name.len() + self.system_use.len() + 1);
        record.push(0); // 长度，末尾回填
        record.push(0); // 扩展属性记录数
        record.extend_from_slice(&self.extent.to_le_bytes());
        record.extend_from_slice(&self.extent.to_be_bytes());
        record.extend_from_slice(&self.size.to_le_bytes());
        record.extend_from_slice(&self.size.to_be_bytes());
        record.extend_from_slice(&[126, 1, 1, 0, 0, 0, 0]); // 2026-01-01 00:00:00，偏移 0
        record.push(self.flags);
        record.push(0); // 单元尺寸
        record.push(0); // 间隔
        record.extend_from_slice(&1u16.to_le_bytes());
        record.extend_from_slice(&1u16.to_be_bytes());
        record.push(self.name.len() as u8);
        record.extend_from_slice(&self.name);
        if self.name.len().is_multiple_of(2) {
            record.push(0); // 记录长度取偶
        }
        record.extend_from_slice(&self.system_use);
        let record_len = record.len();
        assert!(
            record_len <= RECORD_MAX_BYTES,
            "目录记录超过 255 字节（长名要续接区，夹具不支持）"
        );
        record[0] = record_len as u8;
        record
    }
}

/// 双字节序的 32 位（8 字节）
fn both_endian_u32(value: u32) -> [u8; 8] {
    let mut encoded = [0u8; 8];
    encoded[..4].copy_from_slice(&value.to_le_bytes());
    encoded[4..].copy_from_slice(&value.to_be_bytes());
    encoded
}

/// Rock Ridge 的 PX 条目：权限、硬链接数、uid、gid、inode 序号（各 8 字节双字节序，共 44 字节）
fn px_entry(mode: u32, serial: u32) -> Vec<u8> {
    let mut entry = vec![b'P', b'X', 44, 1];
    entry.extend_from_slice(&both_endian_u32(mode));
    entry.extend_from_slice(&both_endian_u32(1));
    entry.extend_from_slice(&both_endian_u32(0));
    entry.extend_from_slice(&both_endian_u32(0));
    entry.extend_from_slice(&both_endian_u32(serial));
    entry
}

/// Rock Ridge 的 NM 条目：另一个名字
fn nm_entry(name: &str) -> Vec<u8> {
    let mut entry = vec![b'N', b'M', 0, 1, 0];
    entry.extend_from_slice(name.as_bytes());
    entry[2] = entry.len() as u8;
    entry
}

/// Rock Ridge 的 SL 条目：符号链接目标（一个不续接的分量）
fn sl_entry(target: &str) -> Vec<u8> {
    let mut entry = vec![b'S', b'L', 0, 1, 0, 0];
    entry.push(target.len() as u8);
    entry.extend_from_slice(target.as_bytes());
    entry[2] = entry.len() as u8;
    entry
}

/// Rock Ridge 的 SP 条目：只出现在根目录的 `.` 记录里
fn sp_entry() -> Vec<u8> {
    vec![b'S', b'P', 7, 1, 0xBE, 0xEF, 0]
}

/// ISO 9660 层的标识符：ASCII 大写、其余字符换成下划线；文件带版本号 `;1`，目录不带
fn iso_identifier(name: &str, is_file: bool) -> Vec<u8> {
    let upper: Vec<u8> = name
        .bytes()
        .map(|byte| {
            if byte.is_ascii_lowercase() {
                byte.to_ascii_uppercase()
            } else if byte.is_ascii_graphic() && byte != b';' {
                byte
            } else {
                b'_'
            }
        })
        .collect();
    let mut identifier = String::from_utf8(upper).expect("标识符是 ASCII");
    if is_file {
        identifier.push_str(";1");
    }
    identifier.into_bytes()
}

/// 一个目录里的文件条数（链接不算，它没有数据）
fn file_count(dir: &IsoDirSpec) -> usize {
    dir.entries
        .iter()
        .filter(|entry| matches!(entry, IsoEntrySpec::File { .. }))
        .count()
}

/// UTF-16BE 的名字
fn utf16be_name(name: &str) -> Vec<u8> {
    name.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// 一个目录区在布局里的位置
struct DirLayout {
    /// 第一个块的序号
    extent: u32,
    /// 字节数（块的整数倍）
    size: u32,
}

/// 一个文件的各段数据
struct FileLayout {
    /// 各段的（块序号, 字节数）
    parts: Vec<(u32, u32)>,
}

/// 先序列出全部目录，连同每个目录的父目录编号（根没有）
fn collect_dirs(root: &IsoDirSpec) -> (Vec<&IsoDirSpec>, Vec<Option<usize>>) {
    let mut dirs = vec![root];
    let mut parents = vec![None];
    let mut pending = vec![0usize];
    while let Some(dir_idx) = pending.pop() {
        for entry in &dirs[dir_idx].entries {
            if let IsoEntrySpec::Dir(child) = entry {
                parents.push(Some(dir_idx));
                dirs.push(child);
                pending.push(dirs.len() - 1);
            }
        }
    }
    (dirs, parents)
}

/// 先序列出全部文件
fn collect_files<'a>(dirs: &[&'a IsoDirSpec]) -> Vec<(&'a String, &'a [u8])> {
    dirs.iter()
        .flat_map(|dir| {
            dir.entries.iter().filter_map(|entry| match entry {
                IsoEntrySpec::File { name, data, .. } => Some((name, data.as_slice())),
                _ => None,
            })
        })
        .collect()
}

/// 文件数据切成各段的长度；空文件也是一段（长度 0）
fn part_lengths(data_len: usize, extent_bytes: Option<usize>) -> Vec<u32> {
    match extent_bytes {
        None => vec![data_len as u32],
        Some(_) if data_len == 0 => vec![0],
        Some(span) => (0..data_len)
            .step_by(span)
            .map(|offset| (data_len - offset).min(span) as u32)
            .collect(),
    }
}

/// 目录里的一条条记录：`.`、`..`、各子项。子目录与文件的位置从布局里取
#[allow(clippy::too_many_arguments)]
fn directory_records(
    spec: &IsoImageSpec,
    dir_idx: usize,
    joliet: bool,
    dir_layouts: &[DirLayout],
    file_layouts: &[FileLayout],
    dirs: &[&IsoDirSpec],
    parents: &[Option<usize>],
) -> Vec<Record> {
    let dir = dirs[dir_idx];
    let is_root = dir_idx == 0;
    // 先序编号：本目录的子目录编号从 dir_idx + 1 起；文件接着先序列在前面那些目录的文件往后数
    // （文件数据的布局是整棵树统一编号的）
    let mut next_dir = dir_idx + 1;
    let mut next_file: usize = dirs[..dir_idx]
        .iter()
        .map(|sibling| file_count(sibling))
        .sum();
    let mut records = vec![
        Record {
            extent: dir_layouts[dir_idx].extent,
            size: dir_layouts[dir_idx].size,
            flags: FLAG_DIRECTORY,
            name: vec![0],
            system_use: if spec.rock_ridge && is_root && !joliet {
                sp_entry()
            } else {
                Vec::new()
            },
        },
        Record {
            extent: dir_layouts[parents[dir_idx].unwrap_or(0)].extent,
            size: 2048,
            flags: FLAG_DIRECTORY,
            name: vec![1],
            system_use: Vec::new(),
        },
    ];
    for entry in &dir.entries {
        let rock_ridge = spec.rock_ridge && !joliet;
        match entry {
            IsoEntrySpec::Dir(child) => {
                let layout = &dir_layouts[next_dir];
                next_dir += 1;
                let mut system_use = Vec::new();
                if rock_ridge {
                    system_use.extend_from_slice(&px_entry(0o40_755, 100));
                    system_use.extend_from_slice(&nm_entry(&child.name));
                }
                records.push(Record {
                    extent: layout.extent,
                    size: layout.size,
                    flags: FLAG_DIRECTORY,
                    name: if joliet {
                        utf16be_name(&child.name)
                    } else {
                        iso_identifier(&child.name, false)
                    },
                    system_use,
                });
            }
            IsoEntrySpec::File { name, mode, .. } => {
                let layout = &file_layouts[next_file];
                next_file += 1;
                let mut system_use = Vec::new();
                if rock_ridge {
                    system_use.extend_from_slice(&px_entry(*mode, 101));
                    system_use.extend_from_slice(&nm_entry(name));
                }
                for (part_idx, (extent, size)) in layout.parts.iter().enumerate() {
                    // 除末段外都带「还有下一段」标记：读取方把它们并成一个文件
                    let more = part_idx + 1 < layout.parts.len();
                    records.push(Record {
                        extent: *extent,
                        size: *size,
                        flags: if more { FLAG_MORE_EXTENTS } else { 0 },
                        name: if joliet {
                            utf16be_name(name)
                        } else {
                            iso_identifier(name, true)
                        },
                        system_use: system_use.clone(),
                    });
                }
            }
            IsoEntrySpec::Link { name, target } => {
                let mut system_use = Vec::new();
                if rock_ridge {
                    system_use.extend_from_slice(&px_entry(0o120_777, 102));
                    system_use.extend_from_slice(&nm_entry(name));
                    system_use.extend_from_slice(&sl_entry(target));
                }
                // 链接在 ISO 层是一条没有数据的记录（Joliet 树里就是一个空文件）
                records.push(Record {
                    extent: FIRST_DESCRIPTOR_BLOCK,
                    size: 0,
                    flags: 0,
                    name: if joliet {
                        utf16be_name(name)
                    } else {
                        iso_identifier(name, true)
                    },
                    system_use,
                });
            }
        }
    }
    records
}

/// 一串记录在目录区里占多少字节：记录不跨块，放不下就跳到下一块
fn directory_bytes(records: &[Record]) -> u32 {
    let mut position = 0usize;
    for record in records {
        let record_len = record.build().len();
        if position % BLOCK_BYTES + record_len > BLOCK_BYTES {
            position = (position / BLOCK_BYTES + 1) * BLOCK_BYTES;
        }
        position += record_len;
    }
    position.div_ceil(BLOCK_BYTES) as u32 * BLOCK_BYTES as u32
}

/// 卷描述符的公共部分
fn descriptor(
    kind: u8,
    volume_id: &str,
    volume_blocks: u32,
    root_record: &[u8],
    joliet: bool,
) -> Vec<u8> {
    let mut descriptor = vec![0u8; BLOCK_BYTES];
    descriptor[0] = kind;
    descriptor[1..6].copy_from_slice(b"CD001");
    descriptor[6] = 1; // 版本
    // 系统 / 卷标识符：Joliet 用 UCS-2BE（32 字节放 16 个单元），其余用 ASCII；空位补空格
    let fill_field = |target: &mut [u8], text: &str| {
        if joliet {
            let units: Vec<u16> = text.encode_utf16().take(16).collect();
            for (unit_idx, unit) in units.iter().enumerate() {
                target[unit_idx * 2..unit_idx * 2 + 2].copy_from_slice(&unit.to_be_bytes());
            }
            target[units.len() * 2..].fill(b' ');
        } else {
            for (byte_idx, byte) in text.as_bytes().iter().take(32).enumerate() {
                target[byte_idx] = *byte;
            }
            target[text.len().min(32)..].fill(b' ');
        }
    };
    let mut system_field = [0u8; 32];
    fill_field(&mut system_field, "zpack fixture");
    descriptor[8..40].copy_from_slice(&system_field);
    let mut volume_field = [0u8; 32];
    fill_field(&mut volume_field, volume_id);
    descriptor[40..72].copy_from_slice(&volume_field);
    descriptor[80..84].copy_from_slice(&volume_blocks.to_le_bytes());
    descriptor[84..88].copy_from_slice(&volume_blocks.to_be_bytes());
    if joliet {
        descriptor[88..91].copy_from_slice(JOLIET_ESCAPE);
    }
    // 卷集大小 / 卷序号 / 逻辑块尺寸：小端 + 大端各一份
    for (at, value) in [(120, 1u16), (124, 1u16), (128, 2048u16)] {
        descriptor[at..at + 2].copy_from_slice(&value.to_le_bytes());
        descriptor[at + 2..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    descriptor[156..190].copy_from_slice(root_record);
    // 四个日期字段填 '0'（没有日期）
    for at in [813, 830, 847, 864] {
        descriptor[at..at + 16].fill(b'0');
    }
    descriptor[881] = 1; // 结构版本
    descriptor
}

/// 拼出一个镜像：系统区 → 卷描述符 → 主树的目录区 → Joliet 树的目录区 → 文件数据
pub fn build_image(spec: &IsoImageSpec) -> Vec<u8> {
    if let Some(extent_bytes) = spec.extent_bytes {
        assert!(
            extent_bytes.is_multiple_of(BLOCK_BYTES),
            "区段跨度必须是块的整数倍"
        );
    }
    let (dirs, parents) = collect_dirs(&spec.root);
    let files = collect_files(&dirs);
    let part_lengths: Vec<Vec<u32>> = files
        .iter()
        .map(|(_, data)| part_lengths(data.len(), spec.extent_bytes))
        .collect();
    // 目录记录的长度只跟名字与系统使用区有关，位置先用占位量出每个目录区的大小
    let unplaced_dirs: Vec<DirLayout> = dirs
        .iter()
        .map(|_| DirLayout { extent: 0, size: 0 })
        .collect();
    let unplaced_files: Vec<FileLayout> = part_lengths
        .iter()
        .map(|parts| FileLayout {
            parts: parts.iter().map(|part_len| (0, *part_len)).collect(),
        })
        .collect();
    let measure = |joliet: bool| -> Vec<u32> {
        (0..dirs.len())
            .map(|dir_idx| {
                directory_bytes(&directory_records(
                    spec,
                    dir_idx,
                    joliet,
                    &unplaced_dirs,
                    &unplaced_files,
                    &dirs,
                    &parents,
                ))
            })
            .collect()
    };
    let primary_sizes = measure(false);
    let joliet_sizes = spec.joliet.then(|| measure(true));

    // 位置：描述符之后先放主树的目录区，再放 Joliet 树的目录区，最后是文件数据
    let descriptor_blocks = 2 + u32::from(spec.joliet);
    let mut next_block = FIRST_DESCRIPTOR_BLOCK + descriptor_blocks;
    let place_dirs = |sizes: &[u32], next_block: &mut u32| -> Vec<DirLayout> {
        sizes
            .iter()
            .map(|size| {
                let layout = DirLayout {
                    extent: *next_block,
                    size: *size,
                };
                *next_block += size.div_ceil(BLOCK_BYTES as u32);
                layout
            })
            .collect()
    };
    let primary_dirs = place_dirs(&primary_sizes, &mut next_block);
    let joliet_dirs = joliet_sizes
        .as_ref()
        .map(|sizes| place_dirs(sizes, &mut next_block));
    let file_layouts: Vec<FileLayout> = part_lengths
        .iter()
        .map(|parts| FileLayout {
            parts: parts
                .iter()
                .map(|part_len| {
                    let part = (next_block, *part_len);
                    next_block += (*part_len).div_ceil(BLOCK_BYTES as u32).max(1);
                    part
                })
                .collect(),
        })
        .collect();
    let volume_blocks = next_block;

    // 写目录区
    let mut image = vec![0u8; FIRST_DESCRIPTOR_BLOCK as usize * BLOCK_BYTES];
    let write_directory = |layout: &DirLayout, records: &[Record], image: &mut Vec<u8>| {
        let start = layout.extent as usize * BLOCK_BYTES;
        let end = start + layout.size as usize;
        image.resize(image.len().max(end), 0);
        let mut position = start;
        for record in records {
            let encoded = record.build();
            if position % BLOCK_BYTES + encoded.len() > BLOCK_BYTES {
                position = (position / BLOCK_BYTES + 1) * BLOCK_BYTES;
            }
            image[position..position + encoded.len()].copy_from_slice(&encoded);
            position += encoded.len();
        }
    };
    for (dir_idx, layout) in primary_dirs.iter().enumerate() {
        let records = directory_records(
            spec,
            dir_idx,
            false,
            &primary_dirs,
            &file_layouts,
            &dirs,
            &parents,
        );
        write_directory(layout, &records, &mut image);
    }
    if let Some(joliet_dirs) = &joliet_dirs {
        for (dir_idx, layout) in joliet_dirs.iter().enumerate() {
            let records = directory_records(
                spec,
                dir_idx,
                true,
                joliet_dirs,
                &file_layouts,
                &dirs,
                &parents,
            );
            write_directory(layout, &records, &mut image);
        }
    }
    // 写文件数据
    for ((_, data), layout) in files.iter().zip(file_layouts.iter()) {
        let mut offset = 0usize;
        for (extent, part_len) in &layout.parts {
            let start = *extent as usize * BLOCK_BYTES;
            let end = start + *part_len as usize;
            image.resize(image.len().max(end), 0);
            image[start..end].copy_from_slice(&data[offset..offset + *part_len as usize]);
            offset += *part_len as usize;
        }
    }
    // 写卷描述符
    let root_record = |layout: &DirLayout, system_use: &[u8]| {
        Record {
            extent: layout.extent,
            size: layout.size,
            flags: FLAG_DIRECTORY,
            name: vec![0],
            system_use: system_use.to_vec(),
        }
        .build()
    };
    let descriptor_at = FIRST_DESCRIPTOR_BLOCK as usize * BLOCK_BYTES;
    let primary = descriptor(
        1,
        &spec.volume_id,
        volume_blocks,
        // 描述符里的根记录只有 34 字节；Rock Ridge 的 SP 条目在根目录区自己的 `.` 记录里
        &root_record(&primary_dirs[0], &[]),
        false,
    );
    image[descriptor_at..descriptor_at + BLOCK_BYTES].copy_from_slice(&primary);
    let mut next_descriptor = descriptor_at + BLOCK_BYTES;
    if let Some(joliet_dirs) = &joliet_dirs {
        let supplementary = descriptor(
            2,
            &spec.volume_id,
            volume_blocks,
            &root_record(&joliet_dirs[0], &[]),
            true,
        );
        image[next_descriptor..next_descriptor + BLOCK_BYTES].copy_from_slice(&supplementary);
        next_descriptor += BLOCK_BYTES;
    }
    let mut terminator = vec![0u8; BLOCK_BYTES];
    terminator[0] = 255;
    terminator[1..6].copy_from_slice(b"CD001");
    terminator[6] = 1;
    image[next_descriptor..next_descriptor + BLOCK_BYTES].copy_from_slice(&terminator);
    image
}
