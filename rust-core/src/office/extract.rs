//! 纯 Rust 免装 Office 的文档结构化提取（`DOCX / DOC / WPS / PPTX / PPT / DPS / ODT / ODP / XLSX / XLS / ODS → Markdown / TXT / HTML`）。
//!
//! 现代 OOXML / ODF 直接在 ZIP+XML 层解析段落、标题层级、粗斜体、超链接、列表、表格与幻灯片章节；
//! 旧二进制 `.doc / .wps / .ppt / .dps / .xls / .et` 经内置 `office_oxide` 内存转成 OOXML 后走同一条提取管线。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek};

use office_oxide::DocumentFormat;
use zip::ZipArchive;

use crate::contract::gopath;
use crate::contract::json::Json;

use super::sheet::{
    CellValue, Sheet, encode_workbook_html, encode_workbook_markdown, parse_word_table,
    read_workbook, sheet_to_markdown,
};
use super::staged::StagedOutput;
use super::xml_lite::{XmlNode, escape_xml, read_zip_xml, upgrade_legacy_to_ooxml_bytes};

/// 提取结果报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractReport {
    pub input: String,
    pub output: String,
    pub source_format: String,
    pub target_format: String,
    pub section_count: usize,
    pub char_count: usize,
    pub size_bytes: u64,
}

impl ExtractReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("source_format", Json::str(self.source_format.clone())),
            ("target_format", Json::str(self.target_format.clone())),
            ("section_count", Json::Int(self.section_count as i64)),
            ("char_count", Json::Int(self.char_count as i64)),
            (
                "size_bytes",
                Json::Int(i64::try_from(self.size_bytes).unwrap_or(i64::MAX)),
            ),
        ])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetMarkup {
    Markdown,
    PlainText,
    Html,
}

#[derive(Clone)]
enum Block {
    Heading(u8, String),
    Paragraph(String),
    ListItem(String),
    Table(Vec<Vec<CellValue>>),
}

/// 将 Office 文档提取为 `.md` / `.txt` / `.html`
pub fn extract_document(input: &str, output: &str) -> Result<ExtractReport, String> {
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }
    let input_ext = gopath::ext(input).trim_start_matches('.').to_ascii_lowercase();
    let raw_out_ext = gopath::ext(output).trim_start_matches('.').to_ascii_lowercase();
    let (target_markup, target_label) = match raw_out_ext.as_str() {
        "md" | "markdown" => (TargetMarkup::Markdown, "md"),
        "txt" | "text" => (TargetMarkup::PlainText, "txt"),
        "html" | "htm" => (TargetMarkup::Html, "html"),
        _ => {
            return Err(format!(
                "文档提取目标扩展名须为 .md / .txt / .html，收到: .{raw_out_ext}"
            ));
        }
    };

    // 表格家族直接走 sheet 模块多格式输出
    if matches!(
        input_ext.as_str(),
        "xlsx" | "xlsm" | "xltx" | "xls" | "et" | "ods"
    ) {
        let workbook = read_workbook(input, &input_ext)?;
        let rendered = match target_markup {
            TargetMarkup::Markdown => encode_workbook_markdown(&workbook),
            TargetMarkup::Html => encode_workbook_html(&workbook),
            TargetMarkup::PlainText => workbook_to_plain_text(&workbook.sheets),
        };
        return commit_extracted(
            input,
            output,
            &input_ext,
            target_label,
            workbook.sheets.len(),
            &rendered,
        );
    }

    let (blocks, sections) = match input_ext.as_str() {
        "docx" | "docm" | "dotx" | "dotm" => {
            let file = File::open(input).map_err(|err| format!("读取失败: {err}"))?;
            extract_docx_blocks(file)?
        }
        "doc" | "wps" => {
            let alias_fmt = (input_ext == "wps").then_some(DocumentFormat::Doc);
            let bytes = upgrade_legacy_to_ooxml_bytes(input, alias_fmt, "docx")?;
            extract_docx_blocks(Cursor::new(bytes))?
        }
        "pptx" | "pptm" | "ppsx" | "potx" | "potm" | "ppsm" => {
            let file = File::open(input).map_err(|err| format!("读取失败: {err}"))?;
            extract_pptx_blocks(file)?
        }
        "ppt" | "dps" => {
            let alias_fmt = (input_ext == "dps").then_some(DocumentFormat::Ppt);
            let bytes = upgrade_legacy_to_ooxml_bytes(input, alias_fmt, "pptx")?;
            extract_pptx_blocks(Cursor::new(bytes))?
        }
        "odt" | "odp" => {
            let file = File::open(input).map_err(|err| format!("读取失败: {err}"))?;
            extract_odf_blocks(file)?
        }
        _ => {
            return Err(format!(
                "不支持提取该格式：.{input_ext}（支持 .docx/.doc/.wps/.pptx/.ppt/.dps/.odt/.odp/.xlsx/.xls/.ods）"
            ));
        }
    };

    let rendered = render_blocks(&blocks, target_markup);
    commit_extracted(
        input,
        output,
        &input_ext,
        target_label,
        sections.max(1),
        &rendered,
    )
}

fn commit_extracted(
    input: &str,
    output: &str,
    source_format: &str,
    target_format: &str,
    section_count: usize,
    rendered: &str,
) -> Result<ExtractReport, String> {
    let char_count = rendered.chars().count();
    let staged = StagedOutput::new(output);
    std::fs::write(staged.temp_path(), rendered.as_bytes())
        .map_err(|err| format!("写入提取结果失败: {err}"))?;
    staged.commit()?;
    let size_bytes = std::fs::metadata(output).map_or(0, |meta| meta.len());
    Ok(ExtractReport {
        input: input.to_string(),
        output: output.to_string(),
        source_format: source_format.to_string(),
        target_format: target_format.to_string(),
        section_count,
        char_count,
        size_bytes,
    })
}

fn workbook_to_plain_text(sheets: &[Sheet]) -> String {
    let mut out = String::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if sheets.len() > 1 {
            out.push_str(&format!("=== {} ===\n", sheet.name));
        }
        for row in &sheet.rows {
            let cols: Vec<String> = row.iter().map(CellValue::display_text).collect();
            out.push_str(&cols.join("\t"));
            out.push('\n');
        }
    }
    out
}

fn extract_docx_blocks<R: Read + Seek>(reader: R) -> Result<(Vec<Block>, usize), String> {
    let mut archive =
        ZipArchive::new(reader).map_err(|err| format!("无法作为 DOCX 包打开: {err}"))?;
    let hyperlinks = parse_docx_hyperlinks(&mut archive);
    let doc_xml = read_zip_xml(&mut archive, "word/document.xml")?;
    let body = doc_xml.child("body").unwrap_or(&doc_xml);

    let mut blocks = Vec::new();
    let mut section_count = 0usize;
    for node in body.child_elements() {
        if node.local_name.eq_ignore_ascii_case("p") {
            if let Some(block) = parse_docx_paragraph(node, &hyperlinks) {
                if matches!(block, Block::Heading(_, _)) {
                    section_count += 1;
                }
                blocks.push(block);
            }
        } else if node.local_name.eq_ignore_ascii_case("tbl") {
            let rows = parse_word_table(node);
            if !rows.is_empty() {
                blocks.push(Block::Table(rows));
            }
        }
    }
    Ok((blocks, section_count.max(1)))
}

fn parse_docx_hyperlinks<R: Read + Seek>(archive: &mut ZipArchive<R>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(rels) = read_zip_xml(archive, "word/_rels/document.xml.rels") {
        for rel in rels.child_elements() {
            if let (Some(id), Some(target)) = (rel.attr("Id"), rel.attr("Target"))
                && rel
                    .attr("Type")
                    .is_some_and(|kind| kind.ends_with("/hyperlink"))
            {
                map.insert(id.to_string(), target.to_string());
            }
        }
    }
    map
}

fn parse_docx_paragraph(p_node: &XmlNode, hyperlinks: &HashMap<String, String>) -> Option<Block> {
    let mut heading_level: Option<u8> = None;
    let mut is_list = false;
    if let Some(p_pr) = p_node.child("pPr") {
        if p_pr.child("numPr").is_some() {
            is_list = true;
        }
        if let Some(style_val) = p_pr.child("pStyle").and_then(|st| st.attr("val")) {
            heading_level = detect_heading_level(style_val);
        }
        if heading_level.is_none()
            && let Some(outline) = p_pr.child("outlineLvl").and_then(|ol| ol.attr("val"))
            && let Ok(lvl) = outline.parse::<u8>()
            && lvl < 6
        {
            heading_level = Some(lvl + 1);
        }
    }

    let mut text = String::new();
    for child in p_node.child_elements() {
        if child.local_name.eq_ignore_ascii_case("r") {
            append_docx_run(child, &mut text);
        } else if child.local_name.eq_ignore_ascii_case("hyperlink") {
            let mut link_label = String::new();
            for run in child.child_elements() {
                if run.local_name.eq_ignore_ascii_case("r") {
                    append_docx_run(run, &mut link_label);
                }
            }
            if let Some(rid) = child.attr("id")
                && let Some(url) = hyperlinks.get(rid)
                && !link_label.trim().is_empty()
            {
                text.push_str(&format!("[{}]({url})", link_label.trim()));
            } else {
                text.push_str(&link_label);
            }
        }
    }

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(level) = heading_level {
        Some(Block::Heading(level.clamp(1, 6), trimmed.to_string()))
    } else if is_list {
        Some(Block::ListItem(trimmed.to_string()))
    } else {
        Some(Block::Paragraph(trimmed.to_string()))
    }
}

fn detect_heading_level(style_val: &str) -> Option<u8> {
    let lower = style_val.to_ascii_lowercase();
    for lvl in 1..=6u8 {
        if lower == format!("heading{lvl}")
            || lower == format!("heading {lvl}")
            || lower == format!("{lvl}")
            || style_val == format!("标题 {lvl}")
            || style_val == format!("标题{lvl}")
        {
            return Some(lvl);
        }
    }
    if lower == "title" || style_val == "标题" {
        return Some(1);
    }
    None
}

fn append_docx_run(r_node: &XmlNode, out: &mut String) {
    let mut bold = false;
    let mut italic = false;
    if let Some(r_pr) = r_node.child("rPr") {
        bold = r_pr
            .child("b")
            .is_some_and(|node| node.attr("val") != Some("0") && node.attr("val") != Some("false"));
        italic = r_pr
            .child("i")
            .is_some_and(|node| node.attr("val") != Some("0") && node.attr("val") != Some("false"));
    }
    let mut run_text = String::new();
    for item in r_node.child_elements() {
        if item.local_name.eq_ignore_ascii_case("t") {
            run_text.push_str(&item.text_content());
        } else if item.local_name.eq_ignore_ascii_case("tab") {
            run_text.push('\t');
        } else if item.local_name.eq_ignore_ascii_case("br") {
            run_text.push('\n');
        }
    }
    if run_text.is_empty() {
        return;
    }
    if bold && italic && !run_text.trim().is_empty() {
        out.push_str(&format!("***{run_text}***"));
    } else if bold && !run_text.trim().is_empty() {
        out.push_str(&format!("**{run_text}**"));
    } else if italic && !run_text.trim().is_empty() {
        out.push_str(&format!("*{run_text}*"));
    } else {
        out.push_str(&run_text);
    }
}

fn extract_pptx_blocks<R: Read + Seek>(reader: R) -> Result<(Vec<Block>, usize), String> {
    let mut archive =
        ZipArchive::new(reader).map_err(|err| format!("无法作为 PPTX 包打开: {err}"))?;

    let mut slide_paths = discover_pptx_slide_paths(&mut archive);
    if slide_paths.is_empty() {
        return Err("PPTX 中未找到任何幻灯片页面".to_string());
    }
    slide_paths.sort_by_key(|path| natural_slide_key(path));

    let mut blocks = Vec::new();
    let slide_count = slide_paths.len();
    for (idx, slide_path) in slide_paths.iter().enumerate() {
        let Ok(slide_xml) = read_zip_xml(&mut archive, slide_path) else {
            continue;
        };
        let (title, slide_blocks) = parse_pptx_slide(&slide_xml);
        let heading = if title.is_empty() {
            format!("幻灯片 {}", idx + 1)
        } else {
            format!("幻灯片 {}：{}", idx + 1, title)
        };
        blocks.push(Block::Heading(2, heading));
        blocks.extend(slide_blocks);
    }
    Ok((blocks, slide_count))
}

fn discover_pptx_slide_paths<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Vec<String> {
    let mut paths = Vec::new();
    for idx in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(idx) {
            let name = String::from_utf8_lossy(entry.name_raw()).replace('\\', "/");
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                paths.push(name);
            }
        }
    }
    paths
}

fn natural_slide_key(path: &str) -> usize {
    path.trim_start_matches("ppt/slides/slide")
        .trim_end_matches(".xml")
        .parse::<usize>()
        .unwrap_or(usize::MAX)
}

fn parse_pptx_slide(slide_xml: &XmlNode) -> (String, Vec<Block>) {
    let mut title = String::new();
    let mut blocks = Vec::new();

    let mut sp_nodes = Vec::new();
    slide_xml.collect_descendants("sp", &mut sp_nodes);
    for sp in sp_nodes {
        let is_title = sp
            .child("nvSpPr")
            .and_then(|nv| nv.child("nvPr"))
            .and_then(|pr| pr.child("ph"))
            .and_then(|ph| ph.attr("type"))
            .is_some_and(|kind| matches!(kind, "title" | "ctrTitle"));

        let mut paragraphs = Vec::new();
        sp.collect_descendants("p", &mut paragraphs);
        for para in paragraphs {
            let mut text_runs = Vec::new();
            para.collect_descendants("t", &mut text_runs);
            let mut line = String::new();
            for run in text_runs {
                line.push_str(&run.text_content());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_title && title.is_empty() {
                title = trimmed.to_string();
            } else {
                blocks.push(Block::ListItem(trimmed.to_string()));
            }
        }
    }

    let mut tbl_nodes = Vec::new();
    slide_xml.collect_descendants("tbl", &mut tbl_nodes);
    for tbl in tbl_nodes {
        let mut rows = Vec::new();
        for tr in tbl.child_elements() {
            if !tr.local_name.eq_ignore_ascii_case("tr") {
                continue;
            }
            let mut cells = Vec::new();
            for tc in tr.child_elements() {
                if !tc.local_name.eq_ignore_ascii_case("tc") {
                    continue;
                }
                let mut t_nodes = Vec::new();
                tc.collect_descendants("t", &mut t_nodes);
                let mut cell_text = String::new();
                for t_node in t_nodes {
                    cell_text.push_str(&t_node.text_content());
                }
                cells.push(CellValue::Text(cell_text.trim().to_string()));
            }
            if cells.iter().any(|c| !c.is_empty()) {
                rows.push(cells);
            }
        }
        if !rows.is_empty() {
            blocks.push(Block::Table(rows));
        }
    }

    (title, blocks)
}

fn extract_odf_blocks<R: Read + Seek>(reader: R) -> Result<(Vec<Block>, usize), String> {
    let mut archive =
        ZipArchive::new(reader).map_err(|err| format!("无法作为 ODF 包打开: {err}"))?;
    let content = read_zip_xml(&mut archive, "content.xml")?;
    let mut blocks = Vec::new();
    let mut sections = 0usize;
    collect_odf_nodes(&content, &mut blocks, &mut sections);
    Ok((blocks, sections.max(1)))
}

fn collect_odf_nodes(node: &XmlNode, blocks: &mut Vec<Block>, sections: &mut usize) {
    for child in node.child_elements() {
        let tag = child.local_name.as_str();
        if tag.eq_ignore_ascii_case("page") {
            *sections += 1;
            let page_name = child
                .attr("name")
                .map(str::to_string)
                .unwrap_or_else(|| format!("页面 {}", *sections));
            blocks.push(Block::Heading(2, page_name));
            collect_odf_nodes(child, blocks, sections);
        } else if tag.eq_ignore_ascii_case("h") {
            let lvl = child
                .attr("outline-level")
                .and_then(|val| val.parse::<u8>().ok())
                .unwrap_or(2)
                .clamp(1, 6);
            let text = child.text_content();
            if !text.trim().is_empty() {
                *sections += 1;
                blocks.push(Block::Heading(lvl, text.trim().to_string()));
            }
        } else if tag.eq_ignore_ascii_case("p") {
            let text = child.text_content();
            if !text.trim().is_empty() {
                blocks.push(Block::Paragraph(text.trim().to_string()));
            }
        } else if tag.eq_ignore_ascii_case("list-item") {
            let text = child.text_content();
            if !text.trim().is_empty() {
                blocks.push(Block::ListItem(text.trim().to_string()));
            }
        } else {
            collect_odf_nodes(child, blocks, sections);
        }
    }
}

fn render_blocks(blocks: &[Block], target: TargetMarkup) -> String {
    match target {
        TargetMarkup::Markdown => {
            let mut out = String::new();
            for block in blocks {
                match block {
                    Block::Heading(lvl, text) => {
                        let hashes = "#".repeat(usize::from(*lvl));
                        out.push_str(&format!("{hashes} {text}\n\n"));
                    }
                    Block::Paragraph(text) => {
                        out.push_str(text);
                        out.push_str("\n\n");
                    }
                    Block::ListItem(text) => {
                        out.push_str(&format!("- {text}\n"));
                    }
                    Block::Table(rows) => {
                        out.push('\n');
                        let temp_sheet = Sheet {
                            name: String::new(),
                            rows: rows.clone(),
                        };
                        out.push_str(&sheet_to_markdown(&temp_sheet));
                        out.push('\n');
                    }
                }
            }
            out.trim_end().to_string() + "\n"
        }
        TargetMarkup::PlainText => {
            let mut out = String::new();
            for block in blocks {
                match block {
                    Block::Heading(_, text) | Block::Paragraph(text) => {
                        out.push_str(&strip_inline_markdown(text));
                        out.push_str("\n\n");
                    }
                    Block::ListItem(text) => {
                        out.push_str("• ");
                        out.push_str(&strip_inline_markdown(text));
                        out.push('\n');
                    }
                    Block::Table(rows) => {
                        for row in rows {
                            let line: Vec<String> =
                                row.iter().map(CellValue::display_text).collect();
                            out.push_str(&line.join("\t"));
                            out.push('\n');
                        }
                        out.push('\n');
                    }
                }
            }
            out.trim_end().to_string() + "\n"
        }
        TargetMarkup::Html => {
            let mut out = String::from(
                r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="UTF-8">
<title>文档导出</title>
<style>
  body { font-family: system-ui, -apple-system, sans-serif; max-width: 860px; margin: 32px auto; padding: 0 20px; line-height: 1.65; color: #1e293b; }
  table { border-collapse: collapse; width: 100%; margin: 16px 0; font-size: 13px; }
  th, td { border: 1px solid #cbd5e1; padding: 6px 10px; text-align: left; }
  th { background: #f8fafc; }
</style>
</head>
<body>
"#,
            );
            let mut in_ul = false;
            for block in blocks {
                if !matches!(block, Block::ListItem(_)) && in_ul {
                    out.push_str("</ul>\n");
                    in_ul = false;
                }
                match block {
                    Block::Heading(lvl, text) => {
                        let clean = strip_inline_markdown(text);
                        out.push_str(&format!("<h{lvl}>{}</h{lvl}>\n", escape_xml(&clean)));
                    }
                    Block::Paragraph(text) => {
                        let clean = strip_inline_markdown(text);
                        out.push_str(&format!("<p>{}</p>\n", escape_xml(&clean)));
                    }
                    Block::ListItem(text) => {
                        if !in_ul {
                            out.push_str("<ul>\n");
                            in_ul = true;
                        }
                        let clean = strip_inline_markdown(text);
                        out.push_str(&format!("  <li>{}</li>\n", escape_xml(&clean)));
                    }
                    Block::Table(rows) => {
                        out.push_str("<table>\n");
                        for (row_idx, row) in rows.iter().enumerate() {
                            let tag = if row_idx == 0 { "th" } else { "td" };
                            out.push_str("  <tr>");
                            for cell in row {
                                out.push_str(&format!(
                                    "<{tag}>{}</{tag}>",
                                    escape_xml(&cell.display_text())
                                ));
                            }
                            out.push_str("</tr>\n");
                        }
                        out.push_str("</table>\n");
                    }
                }
            }
            if in_ul {
                out.push_str("</ul>\n");
            }
            out.push_str("</body>\n</html>\n");
            out
        }
    }
}

fn strip_inline_markdown(text: &str) -> String {
    text.replace("***", "").replace("**", "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_pptx_slides_to_markdown_and_txt() {
        let dir = std::env::temp_dir().join(format!("zpack-extract-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let pptx = dir.join("deck.pptx");
        let md = dir.join("deck.md");
        let txt = dir.join("deck.txt");

        {
            let file = File::create(&pptx).expect("create pptx");
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zip.start_file("ppt/slides/slide1.xml", opts).expect("s1");
            zip.write_all(
                r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
                  <p:cSld><p:spTree>
                    <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>季度汇报</a:t></a:r></a:p></p:txBody></p:sp>
                    <p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody><a:p><a:r><a:t>核心指标达成</a:t></a:r></a:p></p:txBody></p:sp>
                  </p:spTree></p:cSld>
                </p:sld>"#
                    .as_bytes(),
            )
            .expect("write s1");
            zip.finish().expect("finish");
        }

        let rep = extract_document(&pptx.to_string_lossy(), &md.to_string_lossy()).expect("md");
        assert_eq!(rep.section_count, 1);
        let md_content = std::fs::read_to_string(&md).expect("read md");
        assert!(md_content.contains("## 幻灯片 1：季度汇报"), "{md_content}");
        assert!(md_content.contains("- 核心指标达成"), "{md_content}");

        extract_document(&pptx.to_string_lossy(), &txt.to_string_lossy()).expect("txt");
        let txt_content = std::fs::read_to_string(&txt).expect("read txt");
        assert!(txt_content.contains("核心指标达成"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
