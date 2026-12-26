//! 纯 Rust OOXML 变体去宏与模板清洗（零外部套件依赖）：
//! - Word：`docm / dotx / dotm → docx`
//! - Excel：`xlsm / xltx / xltm → xlsx`
//! - PowerPoint：`pptm / ppsx / potx / potm / ppsm → pptx`
//!
//! 原理：直接在 ZIP（OPC）层剥离 `vbaProject.bin` / `vbaData.xml` / `vbaProjectSignature.bin`，
//! 清理 `.rels` 中指向 `vbaProject` 的关系项，并将 `[Content_Types].xml` 中的主部件 MIME 类型改写为
//! 标准无宏文档类型，全程毫秒级无损完成。

use std::fs::File;
use std::io::{Read, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::contract::gopath;

use super::staged::StagedOutput;
use super::xml_lite::{MAX_PACKAGE_ENTRY_BYTES, MAX_PACKAGE_TOTAL_BYTES};
use super::{ConvertResult, Family, Log};

/// 支持清洗的 OOXML 变体输入表：`(输入扩展名, 所属族, 标准主文档 MIME)`
const OOXML_VARIANTS: [(&str, Family, &str); 11] = [
    (
        ".docm",
        Family::Word,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
    ),
    (
        ".dotx",
        Family::Word,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
    ),
    (
        ".dotm",
        Family::Word,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
    ),
    (
        ".xlsm",
        Family::Sheet,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
    ),
    (
        ".xltx",
        Family::Sheet,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
    ),
    (
        ".xltm",
        Family::Sheet,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
    ),
    (
        ".pptm",
        Family::Show,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ),
    (
        ".ppsx",
        Family::Show,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ),
    (
        ".potx",
        Family::Show,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ),
    (
        ".potm",
        Family::Show,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ),
    (
        ".ppsm",
        Family::Show,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ),
];

/// 需要替换为标准主文档 MIME 的全部宏/模板/放映主部件 MIME
const VARIANT_MAIN_CONTENT_TYPES: [&str; 9] = [
    "application/vnd.ms-word.document.macroEnabled.main+xml",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
    "application/vnd.ms-word.template.macroEnabledTemplate.main+xml",
    "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
    "application/vnd.ms-excel.template.macroEnabled.main+xml",
    "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
    "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
    "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
];

/// PowerPoint 另两种带宏放映/模板主部件 MIME
const EXTRA_PPT_CONTENT_TYPES: [&str; 2] = [
    "application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml",
    "application/vnd.ms-powerpoint.template.macroEnabled.main+xml",
];

/// 判断输入扩展名是否属于 OOXML 宏/模板变体
pub fn is_ooxml_variant_ext(ext_lower: &str) -> bool {
    OOXML_VARIANTS.iter().any(|(ext, _, _)| *ext == ext_lower)
}

/// 执行纯 Rust OOXML 去宏与模板转正
pub fn normalize_ooxml(
    input: &str,
    output: &str,
    log: Log<'_>,
) -> Result<(ConvertResult, bool), String> {
    let input_ext = gopath::ext(input).to_lowercase();
    let output_ext = gopath::ext(output).to_lowercase();
    let Some((_, input_family, target_mime)) = OOXML_VARIANTS
        .iter()
        .find(|(ext, _, _)| *ext == input_ext)
    else {
        return Err(format!(
            "不支持的 OOXML 变体扩展名：{input_ext}（支持 .docm/.dotx/.dotm/.xlsm/.xltx/.xltm/.pptm/.ppsx/.potx/.potm/.ppsm）"
        ));
    };
    let expected_target = input_family.target_extension();
    if output_ext != expected_target {
        return Err(format!(
            "跨族或非标准目标扩展名不支持：{input_ext} → {output_ext}（应输出 {expected_target}）"
        ));
    }
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }

    let source_file = File::open(input)
        .map_err(|open_err| format!("读取失败: {}", gopath::go_io_error_text(&open_err)))?;
    let mut archive = ZipArchive::new(source_file)
        .map_err(|zip_err| format!("无法作为 OOXML 压缩包打开（{zip_err}）——文件可能已加密或损坏"))?;

    let staged = StagedOutput::new(output);
    let out_file = File::create(staged.temp_path())
        .map_err(|create_err| format!("创建临时输出失败: {create_err}"))?;
    let mut writer = ZipWriter::new(out_file);
    let deflate_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut total_bytes = 0u64;
    let mut macros_removed = false;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|zip_err| format!("读取 OOXML 条目失败: {zip_err}"))?;
        let name = String::from_utf8_lossy(entry.name_raw()).replace('\\', "/");
        if entry.is_dir() {
            continue;
        }
        if is_vba_payload(&name) {
            macros_removed = true;
            continue;
        }
        if entry.size() > MAX_PACKAGE_ENTRY_BYTES {
            return Err(format!("OOXML 条目 {name} 体积超出安全上限"));
        }
        let mut payload = Vec::new();
        entry
            .take(MAX_PACKAGE_ENTRY_BYTES + 1)
            .read_to_end(&mut payload)
            .map_err(|read_err| format!("解压 OOXML 条目 {name} 失败: {read_err}"))?;
        if payload.len() as u64 > MAX_PACKAGE_ENTRY_BYTES {
            return Err(format!("OOXML 条目 {name} 解压后超出安全上限"));
        }
        total_bytes = total_bytes.saturating_add(payload.len() as u64);
        if total_bytes > MAX_PACKAGE_TOTAL_BYTES {
            return Err("OOXML 包总解压体积超出 512 MiB 安全上限".to_string());
        }

        let rewritten = if name.eq_ignore_ascii_case("[Content_Types].xml") {
            let xml_text = String::from_utf8_lossy(&payload);
            rewrite_content_types(&xml_text, target_mime).into_bytes()
        } else if name.to_ascii_lowercase().ends_with(".rels") {
            let xml_text = String::from_utf8_lossy(&payload);
            let (cleaned, stripped) = strip_vba_relationships(&xml_text);
            if stripped {
                macros_removed = true;
            }
            cleaned.into_bytes()
        } else {
            payload
        };

        writer
            .start_file(&name, deflate_opts)
            .map_err(|zip_err| format!("写入 OOXML 条目 {name} 失败: {zip_err}"))?;
        writer
            .write_all(&rewritten)
            .map_err(|write_err| format!("写入 OOXML 条目 {name} 数据失败: {write_err}"))?;
    }

    writer
        .finish()
        .map_err(|zip_err| format!("封口 OOXML 包失败: {zip_err}"))?;
    staged.commit()?;

    if macros_removed {
        log("已剥离文档内嵌 VBA 宏模块并转换为标准无宏格式".to_string());
    } else {
        log("已将模板/放映包头转换为标准可编辑 OOXML 格式".to_string());
    }

    let size_bytes = std::fs::metadata(output).map_or(0, |meta| meta.len());
    let report = ConvertResult {
        input: input.to_string(),
        output: output.to_string(),
        engine: None,
        source_format: input_ext.trim_start_matches('.').to_string(),
        target_format: output_ext.trim_start_matches('.').to_string(),
        size_bytes,
    };
    Ok((report, macros_removed))
}

fn is_vba_payload(entry_name: &str) -> bool {
    let leaf = entry_name
        .rsplit('/')
        .next()
        .unwrap_or(entry_name)
        .to_ascii_lowercase();
    matches!(
        leaf.as_str(),
        "vbaproject.bin" | "vbadata.xml" | "vbaprojectsignature.bin" | "vbaprojectsignatureagile.bin"
    )
}

fn rewrite_content_types(xml_text: &str, target_mime: &str) -> String {
    let mut updated = xml_text.to_string();
    for old_mime in VARIANT_MAIN_CONTENT_TYPES
        .iter()
        .chain(EXTRA_PPT_CONTENT_TYPES.iter())
    {
        if updated.contains(old_mime) {
            updated = updated.replace(old_mime, target_mime);
        }
    }
    // 剔除指向 vbaProject / vbaData 的 Override 行
    filter_xml_self_closing_tags(&updated, |tag_chunk| {
        let lower = tag_chunk.to_ascii_lowercase();
        !(lower.contains("vbaproject") || lower.contains("vbadata") || lower.contains("ms-office.vbaproject"))
    })
}

fn strip_vba_relationships(xml_text: &str) -> (String, bool) {
    let mut stripped_any = false;
    let cleaned = filter_xml_self_closing_tags(xml_text, |tag_chunk| {
        let lower = tag_chunk.to_ascii_lowercase();
        let is_vba = lower.contains("relationship")
            && !lower.starts_with("<relationships")
            && !lower.starts_with("</relationships")
            && (lower.contains("vbaproject") || lower.contains("vbadata"));
        if is_vba {
            stripped_any = true;
            false
        } else {
            true
        }
    });
    (cleaned, stripped_any)
}

fn filter_xml_self_closing_tags<F>(xml_text: &str, mut keep: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let mut out = String::with_capacity(xml_text.len());
    let mut rest = xml_text;
    while let Some(lt_idx) = rest.find('<') {
        out.push_str(&rest[..lt_idx]);
        let after_lt = &rest[lt_idx..];
        let Some(gt_idx) = after_lt.find('>') else {
            out.push_str(after_lt);
            return out;
        };
        let tag_chunk = &after_lt[..=gt_idx];
        if keep(tag_chunk) {
            out.push_str(tag_chunk);
        }
        rest = &after_lt[gt_idx + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn strips_vba_and_rewrites_docm_to_docx() {
        let dir = std::env::temp_dir().join(format!("zpack-ooxml-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let input_path = dir.join("macro.docm");
        let output_path = dir.join("clean.docx");

        {
            let file = File::create(&input_path).expect("create docm");
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zip.start_file("[Content_Types].xml", opts).expect("ct");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Override PartName="/word/document.xml" ContentType="application/vnd.ms-word.document.macroEnabled.main+xml"/>
  <Override PartName="/word/vbaProject.bin" ContentType="application/vnd.ms-office.vbaProject"/>
</Types>"#,
            )
            .expect("write ct");
            zip.start_file("word/_rels/document.xml.rels", opts).expect("rels");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
            )
            .expect("write rels");
            zip.start_file("word/document.xml", opts).expect("doc");
            zip.write_all(b"<w:document><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>")
                .expect("write doc");
            zip.start_file("word/vbaProject.bin", opts).expect("vba");
            zip.write_all(b"FAKE_VBA_BINARY").expect("write vba");
            zip.finish().expect("finish zip");
        }

        let (res, removed) = normalize_ooxml(
            &input_path.to_string_lossy(),
            &output_path.to_string_lossy(),
            &|_| {},
        )
        .expect("normalize ok");
        assert!(removed);
        assert_eq!(res.source_format, "docm");
        assert_eq!(res.target_format, "docx");

        let out_bytes = std::fs::read(&output_path).expect("read out");
        let mut out_zip = ZipArchive::new(Cursor::new(out_bytes)).expect("open out zip");
        assert!(out_zip.by_name("word/vbaProject.bin").is_err());
        let mut ct = String::new();
        out_zip
            .by_name("[Content_Types].xml")
            .expect("ct")
            .read_to_string(&mut ct)
            .expect("read ct");
        assert!(ct.contains("wordprocessingml.document.main+xml"));
        assert!(!ct.contains("vbaProject"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
