//! 纯 Rust FB2（FictionBook 2.0，含 `.fb2` 与 `.fbz / .fb2.zip`）读写器（零外部依赖）。

use std::fs::File;
use std::io::Read;

use zip::ZipArchive;

use crate::office::xml_lite::{
    MAX_PACKAGE_ENTRY_BYTES, XmlNode, decode_xml_bytes, escape_xml, parse_xml,
};

/// 解析出的 FB2 图书结构
#[derive(Debug, Clone)]
pub(crate) struct ParsedFb2 {
    pub title: String,
    pub author: String,
    pub chapters: Vec<(String, String)>,
}

/// 读取 `.fb2` 或 `.fbz / .fb2.zip` 文件
pub(crate) fn read_fb2_file(input: &str) -> Result<ParsedFb2, String> {
    let raw = std::fs::read(input).map_err(|err| format!("读取 FB2 失败: {err}"))?;
    let xml_bytes = if raw.starts_with(b"PK\x03\x04") {
        extract_fb2_from_zip(input)?
    } else {
        raw
    };
    let xml_text = decode_xml_bytes(&xml_bytes);
    parse_fb2_xml(&xml_text)
}

fn extract_fb2_from_zip(input: &str) -> Result<Vec<u8>, String> {
    let file = File::open(input).map_err(|err| format!("打开 FB2 压缩包失败: {err}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| format!("无效的 FB2 ZIP 容器: {err}"))?;
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|err| format!("读取 FB2 条目失败: {err}"))?;
        let name = String::from_utf8_lossy(entry.name_raw()).to_ascii_lowercase();
        if !entry.is_dir() && (name.ends_with(".fb2") || name.ends_with(".xml")) {
            let mut out = Vec::new();
            entry
                .take(MAX_PACKAGE_ENTRY_BYTES + 1)
                .read_to_end(&mut out)
                .map_err(|err| format!("解压 FB2 内容失败: {err}"))?;
            if out.len() as u64 > MAX_PACKAGE_ENTRY_BYTES {
                return Err("FB2 内容体积超出安全上限".to_string());
            }
            return Ok(out);
        }
    }
    Err("压缩包内未找到 .fb2 条目".to_string())
}

pub(crate) fn parse_fb2_xml(xml_text: &str) -> Result<ParsedFb2, String> {
    let root = parse_xml(xml_text)?;
    let mut title = String::new();
    let mut author = String::new();

    if let Some(desc) = root.child("description")
        && let Some(title_info) = desc.child("title-info")
    {
        if let Some(bt) = title_info.child("book-title") {
            title = bt.text_content().trim().to_string();
        }
        if let Some(au) = title_info.child("author") {
            let mut parts = Vec::new();
            for tag in ["first-name", "middle-name", "last-name", "nickname"] {
                if let Some(node) = au.child(tag) {
                    let text = node.text_content();
                    if !text.trim().is_empty() {
                        parts.push(text.trim().to_string());
                    }
                }
            }
            author = parts.join(" ");
        }
    }

    let mut chapters = Vec::new();
    for body in root.child_elements() {
        if !body.local_name.eq_ignore_ascii_case("body") {
            continue;
        }
        collect_fb2_sections(body, &mut chapters, &title);
    }

    if chapters.is_empty() {
        return Err("FB2 文档中未找到正文内容".to_string());
    }
    Ok(ParsedFb2 {
        title,
        author,
        chapters,
    })
}

fn collect_fb2_sections(parent: &XmlNode, chapters: &mut Vec<(String, String)>, fallback_title: &str) {
    let mut direct_paragraphs = Vec::new();
    for elem in parent.child_elements() {
        if elem.local_name.eq_ignore_ascii_case("section") {
            let has_nested_sections = elem
                .child_elements()
                .any(|child| child.local_name.eq_ignore_ascii_case("section"));
            let sec_title = elem
                .child("title")
                .map(|t_node| t_node.text_content().trim().replace('\n', " "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("第 {} 章", chapters.len() + 1));

            let mut html_lines = Vec::new();
            html_lines.push(format!("<h1>{}</h1>", escape_xml(&sec_title)));
            for child in elem.child_elements() {
                if child.local_name.eq_ignore_ascii_case("title")
                    || child.local_name.eq_ignore_ascii_case("section")
                {
                    continue;
                }
                render_fb2_block(child, &mut html_lines);
            }
            if html_lines.len() > 1 || !has_nested_sections {
                chapters.push((sec_title, html_lines.join("\n")));
            }
            if has_nested_sections {
                collect_fb2_sections(elem, chapters, fallback_title);
            }
        } else if !elem.local_name.eq_ignore_ascii_case("title") {
            render_fb2_block(elem, &mut direct_paragraphs);
        }
    }
    if !direct_paragraphs.is_empty() && chapters.is_empty() {
        let heading = if fallback_title.is_empty() {
            "正文".to_string()
        } else {
            fallback_title.to_string()
        };
        chapters.push((heading, direct_paragraphs.join("\n")));
    }
}

fn render_fb2_block(node: &XmlNode, out: &mut Vec<String>) {
    let tag = node.local_name.as_str();
    if tag.eq_ignore_ascii_case("p") || tag.eq_ignore_ascii_case("v") {
        let text = node.text_content();
        if !text.trim().is_empty() {
            out.push(format!("<p>{}</p>", escape_xml(text.trim())));
        }
    } else if tag.eq_ignore_ascii_case("subtitle") {
        let text = node.text_content();
        if !text.trim().is_empty() {
            out.push(format!("<h2>{}</h2>", escape_xml(text.trim())));
        }
    } else if tag.eq_ignore_ascii_case("empty-line") {
        out.push("<p><br/></p>".to_string());
    } else if tag.eq_ignore_ascii_case("cite")
        || tag.eq_ignore_ascii_case("epigraph")
        || tag.eq_ignore_ascii_case("poem")
        || tag.eq_ignore_ascii_case("stanza")
    {
        for sub in node.child_elements() {
            render_fb2_block(sub, out);
        }
    }
}

/// 将章节序列写出为符合 FictionBook 2.0 规范的 `.fb2` XML 文本
pub(crate) fn encode_fb2_xml(title: &str, author: &str, chapters: &[(String, String)]) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description>
    <title-info>
      <genre>prose</genre>
"#,
    );
    xml.push_str(&format!(
        "      <author><nickname>{}</nickname></author>\n",
        escape_xml(if author.trim().is_empty() {
            "zpack"
        } else {
            author.trim()
        })
    ));
    xml.push_str(&format!(
        "      <book-title>{}</book-title>\n",
        escape_xml(if title.trim().is_empty() {
            "电子书"
        } else {
            title.trim()
        })
    ));
    xml.push_str(
        r#"      <lang>zh</lang>
    </title-info>
  </description>
  <body>
"#,
    );

    for (ch_title, ch_html) in chapters {
        xml.push_str("    <section>\n");
        if !ch_title.trim().is_empty() {
            xml.push_str(&format!(
                "      <title><p>{}</p></title>\n",
                escape_xml(ch_title.trim())
            ));
        }
        let plain = super::html_to_plain_text(ch_html);
        for line in plain.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && trimmed != ch_title.trim() {
                xml.push_str(&format!("      <p>{}</p>\n", escape_xml(trimmed)));
            }
        }
        xml.push_str("    </section>\n");
    }

    xml.push_str("  </body>\n</FictionBook>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_fb2_xml() {
        let sample = encode_fb2_xml(
            "山海纪",
            "佚名",
            &[
                ("第一章 东山".to_string(), "<p>东山之首曰樕𧑤之山。</p>".to_string()),
                ("第二章 南山".to_string(), "<p>南山经之首曰鹊山。</p>".to_string()),
            ],
        );
        let parsed = parse_fb2_xml(&sample).expect("parse fb2");
        assert_eq!(parsed.title, "山海纪");
        assert_eq!(parsed.author, "佚名");
        assert_eq!(parsed.chapters.len(), 2);
        assert!(parsed.chapters[0].1.contains("东山之首"));
    }
}
