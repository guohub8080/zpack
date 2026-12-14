//! 测试夹具：手拼 ar 归档——GNU 系（符号表、长名表、`/N`）与 BSD 系（`#1/N`、`__.SYMDEF`）。

/// 全局魔数
pub const AR_MAGIC: &[u8; 8] = b"!<arch>\n";

/// GNU 系的一个成员
#[derive(Clone)]
pub struct GnuMember {
    pub name: String,
    pub data: Vec<u8>,
    /// 头里的权限字段（八进制文本）
    pub mode: &'static str,
}

/// 造一个 GNU 系成员（权限 644）
pub fn gnu_member(name: &str, data: &[u8]) -> GnuMember {
    GnuMember {
        name: name.to_string(),
        data: data.to_vec(),
        mode: "644",
    }
}

/// BSD 系的一个成员
#[derive(Clone)]
pub struct BsdMember {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    /// 头里的权限字段（八进制文本，BSD 写全 6 位）
    pub mode: &'static str,
}

/// 造一个 BSD 系成员（权限 644）
pub fn bsd_member(name: &[u8], data: &[u8]) -> BsdMember {
    BsdMember {
        name: name.to_vec(),
        data: data.to_vec(),
        mode: "100644",
    }
}

/// 成员头：名字 / 修改时间 / 属主 / 权限 / 尺寸，以 `` `\n `` 收尾
pub fn header(name: &[u8], size: usize, mode: &[u8]) -> Vec<u8> {
    let mut header = Vec::with_capacity(60);
    header.extend_from_slice(name);
    header.resize(16, b' ');
    for (field, width) in [(&b"0"[..], 12), (&b"0"[..], 6), (&b"0"[..], 6), (mode, 8)] {
        header.extend_from_slice(field);
        header.resize(header.len() + width - field.len(), b' ');
    }
    let size_text = size.to_string();
    header.extend_from_slice(size_text.as_bytes());
    header.resize(58, b' ');
    header.extend_from_slice(b"`\n");
    header
}

/// 一个成员：头 + 数据，奇数长度补一个换行
pub fn member(name: &[u8], data: &[u8], mode: &[u8]) -> Vec<u8> {
    let mut blob = header(name, data.len(), mode);
    blob.extend_from_slice(data);
    if data.len() % 2 == 1 {
        blob.push(b'\n');
    }
    blob
}

/// GNU 系归档：符号表 + 长名表（名字超过 15 字节或带空格的走表）+ 各成员。
/// 长名表里的名字以 `/\n` 结尾；符号表的内容随意（读取方不解析）
pub fn gnu_archive(members: &[GnuMember]) -> Vec<u8> {
    let mut long_names = Vec::new();
    let mut table_offsets = Vec::with_capacity(members.len());
    for gnu_member in members {
        if gnu_member.name.len() > 15 || gnu_member.name.contains(' ') {
            table_offsets.push(Some(long_names.len()));
            long_names.extend_from_slice(gnu_member.name.as_bytes());
            long_names.extend_from_slice(b"/\n");
        } else {
            table_offsets.push(None);
        }
    }
    let mut archive = AR_MAGIC.to_vec();
    archive.extend(member(b"/", &[0u8; 8], b"644"));
    if !long_names.is_empty() {
        archive.extend(member(b"//", &long_names, b"644"));
    }
    for (gnu_member, table_offset) in members.iter().zip(table_offsets) {
        let name = match table_offset {
            Some(table_offset) => format!("/{table_offset}").into_bytes(),
            None => format!("{}/", gnu_member.name).into_bytes(),
        };
        archive.extend(member(&name, &gnu_member.data, gnu_member.mode.as_bytes()));
    }
    archive
}

/// BSD 系成员：头里的名字是 `#1/N`，名字是数据区的前 N 字节（NUL 补齐到 4 的倍数），内容跟在后面
pub fn bsd_member_bytes(member_spec: &BsdMember) -> Vec<u8> {
    let stored_len = (member_spec.name.len() + 4) & !3;
    let mut data = member_spec.name.clone();
    data.resize(stored_len, 0);
    data.extend_from_slice(&member_spec.data);
    member(
        format!("#1/{stored_len}").as_bytes(),
        &data,
        member_spec.mode.as_bytes(),
    )
}

/// BSD 系归档：可选的符号表（名字是 `__.SYMDEF SORTED`）+ 各成员
pub fn bsd_archive(with_symbol_table: bool, members: &[BsdMember]) -> Vec<u8> {
    let mut archive = AR_MAGIC.to_vec();
    if with_symbol_table {
        archive.extend(bsd_member_bytes(&BsdMember {
            name: b"__.SYMDEF SORTED".to_vec(),
            data: vec![0u8; 8],
            mode: "100644",
        }));
    }
    for member_spec in members {
        archive.extend(bsd_member_bytes(member_spec));
    }
    archive
}
