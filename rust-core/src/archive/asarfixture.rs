//! 测试夹具：手拼 asar 归档——pickle 长度头 + JSON 目录树 + 连续排布的数据区。
//! 头有两种写法（[`HeaderLayout`]）：Electron 的四个长度字段，和 Go 侧手拼夹具的三个。

use sha2::{Digest, Sha256};

/// 测试里用的校验块尺寸（故意小，几十字节的数据就跨好几块）
pub const TEST_BLOCK_SIZE: usize = 7;

/// asar 里的一个文件
#[derive(Clone)]
pub struct AsarFile {
    pub path: String,
    pub data: Vec<u8>,
    pub executable: bool,
    /// 不在包里：目录里只记尺寸（所在的各级目录也标 `unpacked`），数据去兄弟目录找
    pub unpacked: bool,
    /// 目录里记整文件与逐块的 SHA-256
    pub integrity: bool,
    /// 与前面的某个文件共用同一份数据（内容相同的文件 Electron 会去重）：给那个文件的下标
    pub shares_data_with: Option<usize>,
}

/// 造一个包里的文件（不记校验信息）
pub fn file(path: &str, data: &[u8]) -> AsarFile {
    AsarFile {
        path: path.to_string(),
        data: data.to_vec(),
        executable: false,
        unpacked: false,
        integrity: false,
        shares_data_with: None,
    }
}

/// 整个归档的描述
pub struct AsarSpec {
    pub files: Vec<AsarFile>,
    /// (链接路径, 目标)
    pub links: Vec<(String, String)>,
    pub empty_dirs: Vec<String>,
    /// (名字, 数据)：名字原样当条目名、不按 `/` 拆目录——造不安全的路径样本用
    pub raw_files: Vec<(String, Vec<u8>)>,
}

/// 目录树上的一个节点
enum Node {
    Directory {
        entries: Vec<(String, Node)>,
        unpacked: bool,
    },
    /// 已经序列化好的文件节点（不带外层花括号）
    File(String),
    Link(String),
}

fn json_string(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            control if control.is_control() => {
                quoted.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn value_json(node: &Node, out: &mut String) {
    match node {
        Node::Directory { entries, unpacked } => {
            out.push_str("{\"files\":{");
            for (entry_idx, (entry_name, entry)) in entries.iter().enumerate() {
                if entry_idx > 0 {
                    out.push(',');
                }
                out.push_str(&json_string(entry_name));
                out.push(':');
                value_json(entry, out);
            }
            out.push('}');
            if *unpacked {
                out.push_str(",\"unpacked\":true");
            }
            out.push('}');
        }
        Node::File(fields) => {
            out.push('{');
            out.push_str(fields);
            out.push('}');
        }
        Node::Link(target) => {
            out.push_str("{\"link\":");
            out.push_str(&json_string(target));
            out.push('}');
        }
    }
}

/// 顺着路径走到那个目录（中间的目录缺了就建）
fn directory_mut<'a>(mut node: &'a mut Node, segments: &[&str]) -> &'a mut Node {
    for segment in segments {
        let Node::Directory { entries, .. } = node else {
            panic!("路径的中间一段不是目录: {segment}");
        };
        let position = entries
            .iter()
            .position(|(entry_name, _)| entry_name == segment)
            .unwrap_or_else(|| {
                entries.push((
                    segment.to_string(),
                    Node::Directory {
                        entries: Vec::new(),
                        unpacked: false,
                    },
                ));
                entries.len() - 1
            });
        node = &mut entries[position].1;
    }
    node
}

/// 把一条路径经过的各级目录都标上 `unpacked`
fn mark_directories_unpacked(node: &mut Node, segments: &[&str]) {
    let mut current = node;
    for segment in segments {
        let Node::Directory { entries, unpacked } = current else {
            panic!("路径的中间一段不是目录: {segment}");
        };
        *unpacked = true;
        current = &mut entries
            .iter_mut()
            .find(|(entry_name, _)| entry_name == segment)
            .expect("目录刚建过")
            .1;
    }
}

fn split_path(path: &str) -> (Vec<&str>, &str) {
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().expect("路径非空");
    (segments, name)
}

/// 往父目录里放一个节点
fn attach(root: &mut Node, segments: &[&str], name: &str, node: Node) {
    let Node::Directory { entries, .. } = directory_mut(root, segments) else {
        unreachable!("directory_mut 走到底必是目录");
    };
    entries.push((name.to_string(), node));
}

/// 头的两种写法
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HeaderLayout {
    /// Electron 写的：`[4][头块长度 H][字符串块长度 H − 4][JSON 长度 J]`，JSON 从第 16 字节起
    Electron,
    /// Go 侧手拼夹具的写法：`[4][头块长度 H][JSON 长度 J]`，JSON 从第 12 字节起
    Compact,
}

/// 按 Electron 的写法拼一个 asar；数据区按文件的书写顺序排，共用数据的文件指向同一个偏移
pub fn build_asar(spec: &AsarSpec) -> Vec<u8> {
    build_asar_with(spec, HeaderLayout::Electron)
}

/// 按 Go 侧手拼夹具的写法拼一个 asar（入库的 basic.asar 就是这个样子）
pub fn build_asar_compact(spec: &AsarSpec) -> Vec<u8> {
    build_asar_with(spec, HeaderLayout::Compact)
}

fn build_asar_with(spec: &AsarSpec, layout: HeaderLayout) -> Vec<u8> {
    let mut root = Node::Directory {
        entries: Vec::new(),
        unpacked: false,
    };
    let mut data_region = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    for asar_file in &spec.files {
        let offset = match asar_file.shares_data_with {
            Some(other_idx) => offsets[other_idx],
            None => {
                let offset = data_region.len();
                data_region.extend_from_slice(&asar_file.data);
                offset
            }
        };
        offsets.push(offset);
        let (segments, name) = split_path(&asar_file.path);
        let mut fields = format!("\"size\":{}", asar_file.data.len());
        if asar_file.unpacked {
            fields.push_str(",\"unpacked\":true");
        } else {
            fields.push_str(&format!(",\"offset\":\"{offset}\""));
        }
        if asar_file.executable {
            fields.push_str(",\"executable\":true");
        }
        if asar_file.integrity {
            // 空文件 Electron 记一块「空数据的摘要」
            let blocks: Vec<String> = if asar_file.data.is_empty() {
                vec![sha256_hex(&[])]
            } else {
                asar_file
                    .data
                    .chunks(TEST_BLOCK_SIZE)
                    .map(sha256_hex)
                    .collect()
            };
            fields.push_str(&format!(
                ",\"integrity\":{{\"algorithm\":\"SHA256\",\"hash\":\"{}\",\"blockSize\":{TEST_BLOCK_SIZE},\"blocks\":[{}]}}",
                sha256_hex(&asar_file.data),
                blocks
                    .iter()
                    .map(|block| json_string(block))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        attach(&mut root, &segments, name, Node::File(fields));
        if asar_file.unpacked {
            mark_directories_unpacked(&mut root, &segments);
        }
    }
    for (name, data) in &spec.raw_files {
        let offset = data_region.len();
        data_region.extend_from_slice(data);
        let Node::Directory { entries, .. } = &mut root else {
            unreachable!("根是目录");
        };
        entries.push((
            name.clone(),
            Node::File(format!("\"size\":{},\"offset\":\"{offset}\"", data.len())),
        ));
    }
    for (link_path, target) in &spec.links {
        let (segments, name) = split_path(link_path);
        attach(&mut root, &segments, name, Node::Link(target.clone()));
    }
    for dir_path in &spec.empty_dirs {
        let (segments, name) = split_path(dir_path);
        let Node::Directory { entries, .. } = directory_mut(&mut root, &segments) else {
            unreachable!("directory_mut 走到底必是目录");
        };
        if !entries.iter().any(|(entry_name, _)| entry_name == name) {
            entries.push((
                name.to_string(),
                Node::Directory {
                    entries: Vec::new(),
                    unpacked: false,
                },
            ));
        }
    }
    let mut json = String::new();
    value_json(&root, &mut json);
    // 头块：[u32 JSON 长度][JSON][补齐到 4 的倍数]；数据区从第 8 + 头块长度 字节起
    let padding = (4 - json.len() % 4) % 4;
    let string_block_len = 4 + json.len() + padding;
    // Electron 的头块是 [u32 字符串块长度][字符串块]；手拼的写法里头块就是字符串块本身
    let length_fields: Vec<u32> = match layout {
        HeaderLayout::Electron => vec![
            4,
            (4 + string_block_len) as u32,
            string_block_len as u32,
            json.len() as u32,
        ],
        HeaderLayout::Compact => vec![4, string_block_len as u32, json.len() as u32],
    };
    let mut archive = Vec::new();
    for length_field in length_fields {
        archive.extend_from_slice(&length_field.to_le_bytes());
    }
    archive.extend_from_slice(json.as_bytes());
    archive.resize(archive.len() + padding, b' ');
    archive.extend_from_slice(&data_region);
    archive
}
