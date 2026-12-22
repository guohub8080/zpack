//! 写出：先落到同目录的临时文件，成功再改名覆盖——失败不留半成品，也不碰输出路径上原有的文件
//! （Go 侧的 CLI 在失败时无条件删输出：合并一失败，同名的旧文件就没了）。
//!
//! 文档标识 `/ID` 按内容重算：同一个输入产出同一份字节，改过的文档不再顶着原来的标识。
//! 同目录是为了改名落在同一个文件系统上（原子替换）。

use std::ffi::{OsStr, OsString};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use lopdf::{Document, Object, StringFormat, Writer};
use sha2::{Digest, Sha256};

use crate::contract::gopath;

/// 临时文件名最多尝试的次数（名字带随机后缀，撞名的概率可以忽略）
const MAX_TEMP_ATTEMPTS: u32 = 10_000;

/// 把文档写到 `output_path`：先写临时文件，再改名覆盖
pub fn save_document(document: &mut Document, output_path: &str) -> Result<(), String> {
    refresh_document_id(document);
    save_document_preserving_id(document, output_path)
}

/// 确保文档具备 `/ID`（PDF 加密规范要求加密前必须写入稳定 `/ID`）
pub fn ensure_document_id(document: &mut Document) {
    let digest = Object::String(content_digest(document).to_vec(), StringFormat::Hexadecimal);
    document
        .trailer
        .set("ID", Object::Array(vec![digest.clone(), digest]));
}

/// 保持现有 `/ID` 原样写出（已加密文档加密后绝不可改 `/ID`）
pub fn save_document_preserving_id(
    document: &mut Document,
    output_path: &str,
) -> Result<(), String> {
    // 交叉引用表的 `/Size` 是文件里最大的对象号加一。lopdf 记的最大对象号是读进来时的
    // 交叉引用表长度，删过对象不会跟着变小——写出去尾巴上挂一串空闲条目，qpdf 会告警
    document.max_id = document
        .objects
        .keys()
        .map(|(object_number, _)| *object_number)
        .max()
        .unwrap_or(0);
    let (temp_path, writer) = create_temp_file(output_path)?;
    let write_result = write_document(document, writer);
    if let Err(error_text) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error_text);
    }
    if let Err(rename_err) = std::fs::rename(&temp_path, output_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "写出失败: {}",
            gopath::go_path_error("rename", output_path, &rename_err)
        ));
    }
    Ok(())
}

fn write_document(
    document: &mut Document,
    mut writer: BufWriter<std::fs::File>,
) -> Result<(), String> {
    document
        .save_to(&mut writer)
        .and_then(|()| writer.flush())
        .map_err(|save_err| format!("写出失败: {save_err}"))
}

/// 在输出文件所在目录里新建临时文件（独占创建，已存在就换个后缀再试）
fn create_temp_file(output_path: &str) -> Result<(PathBuf, BufWriter<std::fs::File>), String> {
    let output = Path::new(output_path);
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = output
        .file_name()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| OsStr::new("output.pdf"));
    let mut last_error = String::from("写出失败: 输出目录里的临时文件名都已被占用");
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".zpack-{}.tmp", random_suffix()));
        let temp_path = parent.join(temp_name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, BufWriter::new(file))),
            Err(create_err) if create_err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(create_err) => {
                // 报输出路径：临时文件名带随机后缀，说出来也没人认得
                last_error = format!(
                    "写出失败: {}",
                    gopath::go_path_error("open", output_path, &create_err)
                );
                break;
            }
        }
    }
    Err(last_error)
}

/// 临时文件名的随机后缀（十进制数字串，同 `os.CreateTemp`）
fn random_suffix() -> String {
    use rand::RngExt as _;
    rand::rng().random::<u32>().to_string()
}

/// 文档标识：原来带 `/ID` 的文档按内容重算一对（两段相同——阅读器只要求它稳定）。
/// 不带的不添：规范里只有加密文档必须有
fn refresh_document_id(document: &mut Document) {
    if !document.trailer.has(b"ID") {
        return;
    }
    let digest = Object::String(content_digest(document).to_vec(), StringFormat::Hexadecimal);
    document
        .trailer
        .set("ID", Object::Array(vec![digest.clone(), digest]));
}

/// 全部对象的内容摘要：对象号、代次与对象字节都算进去，按对象号排序（与写出顺序一致）
fn content_digest(document: &Document) -> [u8; 32] {
    let mut sink = DigestSink(Sha256::new());
    sink.0.update(document.version.as_bytes());
    for ((object_number, generation), object) in &document.objects {
        // 对象流 / 交叉引用流 / 线性化字典在写出时重新生成，不进摘要
        if is_regenerated_on_save(object) {
            continue;
        }
        sink.0
            .update(format!("{object_number} {generation} obj\n").as_bytes());
        let _ = Writer::write_object(&mut sink, object);
        sink.0.update(b"\nendobj\n");
    }
    sink.0.finalize().into()
}

fn is_regenerated_on_save(object: &Object) -> bool {
    matches!(object.type_name(), Ok(name) if name == b"ObjStm" || name == b"XRef" || name == b"Linearized")
}

/// 给 `lopdf::Writer::write_object` 用的摘要出口（sha2 的散列器不实现 `io::Write`）
struct DigestSink(Sha256);

impl Write for DigestSink {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.update(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use lopdf::Dictionary;

    use super::super::testutil::{load, scratch_dir, serialize_with_trailer};
    use super::*;

    /// 带对象 1、2 的最小文档，目录里带 `/ID`
    fn tiny_pdf() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [] /Count 0 >>",
        ];
        serialize_with_trailer(
            &objects,
            "/ID [<00112233445566778899aabbccddeeff><00112233445566778899aabbccddeeff>]",
        )
    }

    fn id_of(bytes: &[u8]) -> String {
        let document = load(bytes);
        let Object::Array(parts) = &document.trailer.get(b"ID").expect("带 /ID") else {
            panic!("ID 不是数组");
        };
        match &parts[0] {
            Object::String(digest, _) => digest.iter().map(|byte| format!("{byte:02x}")).collect(),
            other => panic!("ID 不是字符串: {other:?}"),
        }
    }

    #[test]
    fn document_id_follows_the_content() {
        let dir = scratch_dir("id");
        let output = dir.join("out.pdf");
        let mut document = load(&tiny_pdf());
        save_document(&mut document, &output.to_string_lossy()).expect("写出");
        let first = std::fs::read(&output).expect("读回");
        assert!(id_of(&first) != "00112233445566778899aabbccddeeff");

        // 同一个文档再写一次：字节完全相同
        save_document(&mut document, &output.to_string_lossy()).expect("写出");
        assert_eq!(std::fs::read(&output).expect("读回"), first);

        // 改了内容，标识跟着变
        document
            .catalog_mut()
            .expect("目录")
            .set("ViewerPreferences", Dictionary::new());
        save_document(&mut document, &output.to_string_lossy()).expect("写出");
        let changed = std::fs::read(&output).expect("读回");
        assert_ne!(changed, first);
        assert_ne!(id_of(&changed), id_of(&first));

        // 原来不带 /ID 的文档不添
        let plain = tiny_pdf();
        let plain = String::from_utf8_lossy(&plain).replace(
            " /ID [<00112233445566778899aabbccddeeff><00112233445566778899aabbccddeeff>]",
            "",
        );
        let mut document = load(plain.as_bytes());
        save_document(&mut document, &output.to_string_lossy()).expect("写出");
        let saved = load(&std::fs::read(&output).expect("读回"));
        assert!(!saved.trailer.has(b"ID"));
        std::fs::remove_dir_all(dir).ok();
    }

    /// 交叉引用表写出去之后 `/Size` 与最大的对象号对得上：删掉尾部的对象，表要跟着收短
    #[test]
    fn xref_size_follows_the_highest_object_left() {
        let dir = scratch_dir("size");
        let output = dir.join("out.pdf");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>",
            "<< /Type /Annot /Subtype /Link >>",
            "<< /Type /Annot /Subtype /Link >>",
        ];
        let mut document = load(&serialize_with_trailer(&objects, ""));
        assert_eq!(document.max_id, 5);
        document.objects.remove(&(5, 0));
        document.objects.remove(&(4, 0));
        save_document(&mut document, &output.to_string_lossy()).expect("写出");
        // 文件头之后有四个非文本的二进制标记字节，按字节读
        let saved = std::fs::read(&output).expect("读回");
        assert!(
            saved.windows(8).any(|window| window == b"/Size 4/"),
            "删掉对象 4、5 之后 /Size 应当是 4: {}",
            String::from_utf8_lossy(&saved)
        );
        assert!(saved.windows(7).any(|window| window == b"trailer"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn failed_writes_leave_the_old_file_alone() {
        let dir = scratch_dir("keep");
        let output = dir.join("out.pdf");
        std::fs::write(&output, b"previous content").expect("预置旧文件");

        // 目录不存在：写不出来，旧文件原样在，也不留临时文件
        let missing_dir = dir.join("no-such-dir").join("out.pdf");
        let mut document = load(&tiny_pdf());
        let error_text = save_document(&mut document, &missing_dir.to_string_lossy())
            .expect_err("目录不存在应当失败");
        assert!(error_text.starts_with("写出失败: "), "{error_text}");

        // 输出路径是个目录：改名失败，同样不留痕
        let error_text =
            save_document(&mut document, &dir.to_string_lossy()).expect_err("输出是目录应当失败");
        assert!(error_text.starts_with("写出失败: "), "{error_text}");
        assert_eq!(std::fs::read(&output).expect("旧文件"), b"previous content");
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .expect("列目录")
            .map(|entry| entry.expect("项").file_name().to_string_lossy().to_string())
            .filter(|name| name.contains(".zpack-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        std::fs::remove_dir_all(dir).ok();
    }
}
