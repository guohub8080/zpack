//! 测试夹具：按对象号手拼的小 PDF，不依赖机器上装没装外部工具。
//! 真实工具产出的样本（qpdf / pymupdf 造的）在差分用例的夹具脚本里，不进单元测试。

use std::path::{Path, PathBuf};

use lopdf::{Document, LoadOptions};
use md5::{Digest, Md5};

/// 拼出来的文件的版本（对象体自己写的版本不受它影响）
const HEADER: &[u8] = b"%PDF-1.4\n";

/// 按对象号排好的对象体（下标 = 对象号 − 1）拼成一个带经典 xref 表的 PDF：1 号是目录
pub(crate) fn serialize(bodies: &[impl AsRef<str>]) -> Vec<u8> {
    serialize_with_trailer(bodies, "")
}

/// 同 [`serialize`]，文件尾字典里多写一段（如 `/ID [...]`）
pub(crate) fn serialize_with_trailer(bodies: &[impl AsRef<str>], trailer_extra: &str) -> Vec<u8> {
    let mut out = HEADER.to_vec();
    let mut offsets = Vec::with_capacity(bodies.len());
    for (idx, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", idx + 1, body.as_ref()).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", bodies.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let extra = if trailer_extra.is_empty() {
        String::new()
    } else {
        format!(" {trailer_extra}")
    };
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R{extra} >>\nstartxref\n{xref}\n%%EOF",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// 从内存读入（与引擎同一套读取选项）
pub(crate) fn load(bytes: &[u8]) -> Document {
    Document::load_mem_with_options(bytes, LoadOptions::default()).expect("读取")
}

/// 本次测试进程独占的临时目录（已创建）；`tag` 区分用例
pub(crate) fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zpack-pdf-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 把 PDF 写进临时目录，返回路径字符串
pub(crate) fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("写夹具");
    path_to_string(&path)
}

/// 临时目录里一个文件的路径字符串（文件还不存在）
pub(crate) fn temp_path(dir: &Path, name: &str) -> String {
    path_to_string(&dir.join(name))
}

fn path_to_string(path: &Path) -> String {
    path.to_str().expect("路径是 UTF-8").to_string()
}

/// 标准安全处理器把口令补足 32 字节用的填充串（PDF 32000-1 的 7.6.3.2 节）
const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// 加密字典里的权限位：全开
const PERMISSIONS: i32 = -1;

/// RC4 流加密（只给手拼加密夹具用）
fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut state: Vec<u8> = (0..=255u8).collect();
    let mut shuffle = 0u8;
    for round in 0..256 {
        shuffle = shuffle
            .wrapping_add(state[round])
            .wrapping_add(key[round % key.len()]);
        state.swap(round, shuffle as usize);
    }
    let mut out = Vec::with_capacity(data.len());
    let (mut left, mut right) = (0u8, 0u8);
    for &byte in data {
        left = left.wrapping_add(1);
        right = right.wrapping_add(state[left as usize]);
        state.swap(left as usize, right as usize);
        out.push(byte ^ state[(state[left as usize].wrapping_add(state[right as usize])) as usize]);
    }
    out
}

/// 口令补足 32 字节：后面接填充串的**前** 32 − n 字节（不是它的后半段——头一回就记反了，
/// 让 qpdf 判了「密码错」）；超过 32 字节取前 32 字节
fn pad(password: &str) -> [u8; 32] {
    let mut padded = [0u8; 32];
    let bytes = password.as_bytes();
    let length = bytes.len().min(32);
    padded[..length].copy_from_slice(&bytes[..length]);
    padded[length..].copy_from_slice(&PADDING[..32 - length]);
    padded
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// 一个两页的加密 PDF：标准安全处理器，PDF 1.3 的 40 位 RC4、修订版 2（算法短，手拼得了；
/// 与真实工具产出的样本对过——qpdf 与 pdfinfo 都认）。页面没有内容流与字符串，加密只体现在
/// 文件尾的 `/Encrypt` 字典上。`user_password` 留空 = 只设属主密码（空口令打得开）
pub(crate) fn encrypted_doc(owner_password: &str, user_password: &str) -> Vec<u8> {
    let file_id = [
        0x0C, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE,
        0xFF,
    ];
    let user_padded = pad(user_password);
    // 属主口令没给就用用户口令的
    let owner_padded = if owner_password.is_empty() {
        user_padded
    } else {
        pad(owner_password)
    };
    let owner_key = &Md5::digest(owner_padded)[..5];
    let owner_entry = rc4(owner_key, &user_padded);
    let mut key_input = user_padded.to_vec();
    key_input.extend_from_slice(&owner_entry);
    key_input.extend_from_slice(&PERMISSIONS.to_le_bytes());
    key_input.extend_from_slice(&file_id);
    let key = &Md5::digest(&key_input)[..5];
    let user_entry = rc4(key, &PADDING);
    let encrypt = format!(
        "<< /Filter /Standard /V 1 /R 2 /P {PERMISSIONS} /O <{}> /U <{}> >>",
        hex(&owner_entry),
        hex(&user_entry)
    );
    let id_hex = hex(&file_id);
    serialize_with_trailer(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>",
            encrypt.as_str(),
        ],
        &format!("/Encrypt 5 0 R /ID [<{id_hex}><{id_hex}>]"),
    )
}
