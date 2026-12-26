//! 轻量安全的纯 Rust XML 解析与转义底座（零新依赖，防实体/深度炸弹）。
//!
//! 供 Office（`XLSX / ODS / DOCX / PPTX / OFD`）、电子书（`FB2`）与矢量图（`SVG`）共用。
//! 只处理文档结构所需的标签、属性、文本、CDATA、注释与字符实体，严控最大嵌套深度与单条目字节上限。

use std::io::Read;

use zip::ZipArchive;

/// 单个压缩包内 XML/资源条目的最大解压字节数（128 MiB，防 ZIP 炸弹）
pub(crate) const MAX_PACKAGE_ENTRY_BYTES: u64 = 128 * 1024 * 1024;

/// 整包累计允许解压的最大字节数（512 MiB，防多条目膨胀炸弹）
pub(crate) const MAX_PACKAGE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

/// XML 树允许的最大嵌套深度（防恶意深层标签导致栈溢出）
const MAX_XML_DEPTH: usize = 256;

/// XML 树节点子节点类型
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum XmlChild {
    Element(XmlNode),
    Text(String),
}

/// 轻量 XML 元素节点
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XmlNode {
    /// 去掉命名空间前缀后的本地标签名（如 `ofd:TextObject` -> `TextObject`）
    pub local_name: String,
    /// 原始完整标签名
    pub raw_name: String,
    /// 属性表 `(原始属性名, 反转义后的值)`
    pub attrs: Vec<(String, String)>,
    /// 子节点序列
    pub children: Vec<XmlChild>,
}

impl XmlNode {
    /// 按本地属性名（忽略命名空间前缀与 ASCII 大小写）查找属性值
    pub(crate) fn attr(&self, target_local_name: &str) -> Option<&str> {
        self.attrs.iter().find_map(|(raw_key, val)| {
            let local_key = strip_ns_prefix(raw_key);
            if local_key.eq_ignore_ascii_case(target_local_name)
                || raw_key.eq_ignore_ascii_case(target_local_name)
            {
                Some(val.as_str())
            } else {
                None
            }
        })
    }

    /// 遍历所有直接子元素
    pub(crate) fn child_elements(&self) -> impl Iterator<Item = &XmlNode> {
        self.children.iter().filter_map(|child| match child {
            XmlChild::Element(node) => Some(node),
            XmlChild::Text(_) => None,
        })
    }

    /// 按本地标签名查找第一个直接子元素
    pub(crate) fn child(&self, target_local_name: &str) -> Option<&XmlNode> {
        self.child_elements()
            .find(|node| node.local_name.eq_ignore_ascii_case(target_local_name))
    }

    /// 递归收集后代中所有匹配本地标签名的元素
    pub(crate) fn collect_descendants<'a>(&'a self, target_local_name: &str, out: &mut Vec<&'a XmlNode>) {
        for elem in self.child_elements() {
            if elem.local_name.eq_ignore_ascii_case(target_local_name) {
                out.push(elem);
            }
            elem.collect_descendants(target_local_name, out);
        }
    }

    /// 拼接当前节点及其全部后代中的纯文本
    pub(crate) fn text_content(&self) -> String {
        let mut buf = String::new();
        self.append_text(&mut buf);
        buf
    }

    fn append_text(&self, buf: &mut String) {
        for child in &self.children {
            match child {
                XmlChild::Text(text) => buf.push_str(text),
                XmlChild::Element(elem) => elem.append_text(buf),
            }
        }
    }
}

/// 剥离 XML 命名空间前缀（`w:tbl` -> `tbl`）
pub(crate) fn strip_ns_prefix(raw_name: &str) -> &str {
    match raw_name.rsplit_once(':') {
        Some((_, local)) => local,
        None => raw_name,
    }
}

/// 从 `ZipArchive` 安全读取指定条目字节（带单条目尺寸护栏，兼容斜杠大小写回退）
pub(crate) fn read_zip_entry_bytes<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    entry_name: &str,
) -> Result<Vec<u8>, String> {
    let normalized = entry_name.trim_start_matches('/');
    let resolved_index = (0..archive.len()).find(|&idx| {
        archive.by_index_raw(idx).ok().is_some_and(|file| {
            let candidate = String::from_utf8_lossy(file.name_raw()).replace('\\', "/");
            let candidate_trimmed = candidate.trim_start_matches('/');
            candidate_trimmed == normalized || candidate_trimmed.eq_ignore_ascii_case(normalized)
        })
    });
    let Some(entry_idx) = resolved_index else {
        return Err(format!("包内缺少条目: {normalized}"));
    };
    let entry = archive
        .by_index(entry_idx)
        .map_err(|zip_err| format!("读取包内条目 {normalized} 失败: {zip_err}"))?;
    if entry.size() > MAX_PACKAGE_ENTRY_BYTES {
        return Err(format!("包内条目 {normalized} 体积超出安全上限"));
    }
    let capacity = usize::try_from(entry.size().min(16 * 1024 * 1024)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    entry
        .take(MAX_PACKAGE_ENTRY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|read_err| format!("解压包内条目 {normalized} 失败: {read_err}"))?;
    if bytes.len() as u64 > MAX_PACKAGE_ENTRY_BYTES {
        return Err(format!("包内条目 {normalized} 解压后体积超出安全上限"));
    }
    Ok(bytes)
}

/// 从 `ZipArchive` 安全读取并解析 XML 条目
pub(crate) fn read_zip_xml<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    entry_name: &str,
) -> Result<XmlNode, String> {
    let bytes = read_zip_entry_bytes(archive, entry_name)?;
    let text = decode_xml_bytes(&bytes);
    parse_xml(&text)
}

/// 自动识别 UTF-8 / UTF-8 BOM / UTF-16LE / UTF-16BE / GBK 文本编码
pub(crate) fn decode_xml_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(bytes) {
        Ok(valid) => valid.to_string(),
        Err(_) => crate::archive::gbk::decode_gbk(bytes),
    }
}

/// 解析 XML 字符串为根 [`XmlNode`]（忽略顶层声明、DOCTYPE 与注释）
pub(crate) fn parse_xml(xml_source: &str) -> Result<XmlNode, String> {
    let trimmed = xml_source.trim_start_matches('\u{feff}');
    let bytes = trimmed.as_bytes();
    let mut cursor = 0usize;
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;

    while cursor < bytes.len() {
        if let Some(lt_offset) = memchr_byte(b'<', &bytes[cursor..]) {
            let text_end = cursor + lt_offset;
            if text_end > cursor
                && let Some(parent) = stack.last_mut()
            {
                let raw_slice = &trimmed[cursor..text_end];
                if !raw_slice.is_empty() {
                    let decoded = unescape_xml(raw_slice);
                    if !decoded.is_empty() {
                        parent.children.push(XmlChild::Text(decoded));
                    }
                }
            }
            cursor = text_end;
            let rest = &trimmed[cursor..];
            if rest.starts_with("<!--") {
                if let Some(end_comment) = rest.find("-->") {
                    cursor += end_comment + 3;
                    continue;
                }
                return Err("XML 注释未闭合".to_string());
            }
            if let Some(cdata_body) = rest.strip_prefix("<![CDATA[") {
                let Some(end_cdata) = cdata_body.find("]]>") else {
                    return Err("XML CDATA 未闭合".to_string());
                };
                if let Some(parent) = stack.last_mut() {
                    parent
                        .children
                        .push(XmlChild::Text(cdata_body[..end_cdata].to_string()));
                }
                cursor += 9 + end_cdata + 3;
                continue;
            }
            if rest.starts_with("<?") {
                let Some(end_pi) = rest.find("?>") else {
                    return Err("XML 处理指令未闭合".to_string());
                };
                cursor += end_pi + 2;
                continue;
            }
            if rest.starts_with("<!") {
                let end_decl = skip_bang_declaration(rest)?;
                cursor += end_decl;
                continue;
            }
            if rest.starts_with("</") {
                let Some(gt_offset) = rest.find('>') else {
                    return Err("XML 闭合标签缺少 >".to_string());
                };
                let closing_name = rest[2..gt_offset].trim();
                let closing_local = strip_ns_prefix(closing_name);
                cursor += gt_offset + 1;
                if let Some(finished) = stack.pop() {
                    if !finished.local_name.eq_ignore_ascii_case(closing_local)
                        && !finished.raw_name.eq_ignore_ascii_case(closing_name)
                    {
                        // 宽容处理个别非严格嵌套的 HTML/FB2 自闭合标签：把不匹配的节点挂回上层
                        if let Some(parent) = stack.last_mut() {
                            parent.children.push(XmlChild::Element(finished));
                            if let Some(matched) = stack.pop() {
                                attach_finished(matched, &mut stack, &mut root);
                            }
                        } else {
                            root = Some(finished);
                        }
                    } else {
                        attach_finished(finished, &mut stack, &mut root);
                    }
                }
                continue;
            }

            // 普通起始标签 `<tag attr="val" ...>` 或 `<tag .../>`
            let (tag_end_len, self_closing, node) = parse_start_tag(rest)?;
            cursor += tag_end_len;
            if self_closing {
                attach_finished(node, &mut stack, &mut root);
            } else {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err("XML 嵌套层级超出安全上限".to_string());
                }
                stack.push(node);
            }
        } else {
            if let Some(parent) = stack.last_mut() {
                let raw_slice = &trimmed[cursor..];
                let decoded = unescape_xml(raw_slice);
                if !decoded.is_empty() {
                    parent.children.push(XmlChild::Text(decoded));
                }
            }
            break;
        }
    }

    while let Some(unfinished) = stack.pop() {
        attach_finished(unfinished, &mut stack, &mut root);
    }

    root.ok_or_else(|| "XML 文档中未找到根元素".to_string())
}

fn attach_finished(finished: XmlNode, stack: &mut [XmlNode], root: &mut Option<XmlNode>) {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(XmlChild::Element(finished));
    } else if root.is_none() {
        *root = Some(finished);
    }
}

fn memchr_byte(needle: u8, haystack: &[u8]) -> Option<usize> {
    haystack.iter().position(|&byte| byte == needle)
}

fn skip_bang_declaration(rest: &str) -> Result<usize, String> {
    let bytes = rest.as_bytes();
    let mut idx = 2usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<u8> = None;
    while idx < bytes.len() {
        let ch = bytes[idx];
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            }
        } else if ch == b'"' || ch == b'\'' {
            quote = Some(ch);
        } else if ch == b'[' {
            bracket_depth += 1;
        } else if ch == b']' {
            bracket_depth = bracket_depth.saturating_sub(1);
        } else if ch == b'>' && bracket_depth == 0 {
            return Ok(idx + 1);
        }
        idx += 1;
    }
    Err("XML 声明未闭合".to_string())
}

fn parse_start_tag(rest: &str) -> Result<(usize, bool, XmlNode), String> {
    let bytes = rest.as_bytes();
    let mut idx = 1usize;
    let mut quote: Option<u8> = None;
    let mut gt_pos: Option<usize> = None;
    while idx < bytes.len() {
        let ch = bytes[idx];
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            }
        } else if ch == b'"' || ch == b'\'' {
            quote = Some(ch);
        } else if ch == b'>' {
            gt_pos = Some(idx);
            break;
        }
        idx += 1;
    }
    let Some(end_idx) = gt_pos else {
        return Err("XML 起始标签缺少 >".to_string());
    };
    let mut inside = &rest[1..end_idx];
    let self_closing = inside.trim_end().ends_with('/');
    if self_closing {
        let trimmed_inside = inside.trim_end();
        inside = &trimmed_inside[..trimmed_inside.len() - 1];
    }
    let inside = inside.trim();
    if inside.is_empty() {
        return Err("XML 发现空标签 <>".to_string());
    }
    let name_end = inside
        .find(|ch: char| ch.is_whitespace() || ch == '/')
        .unwrap_or(inside.len());
    let raw_name = inside[..name_end].to_string();
    let local_name = strip_ns_prefix(&raw_name).to_string();
    let attrs = parse_attributes(&inside[name_end..]);
    let node = XmlNode {
        local_name,
        raw_name,
        attrs,
        children: Vec::new(),
    };
    Ok((end_idx + 1, self_closing, node))
}

fn parse_attributes(attr_slice: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = attr_slice.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        while idx < bytes.len() && (bytes[idx].is_ascii_whitespace() || bytes[idx] == b'/') {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let key_start = idx;
        while idx < bytes.len()
            && !bytes[idx].is_ascii_whitespace()
            && bytes[idx] != b'='
            && bytes[idx] != b'/'
        {
            idx += 1;
        }
        let key = attr_slice[key_start..idx].trim();
        if key.is_empty() {
            idx += 1;
            continue;
        }
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() || bytes[idx] != b'=' {
            attrs.push((key.to_string(), String::new()));
            continue;
        }
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            attrs.push((key.to_string(), String::new()));
            break;
        }
        let quote_char = bytes[idx];
        if quote_char == b'"' || quote_char == b'\'' {
            idx += 1;
            let val_start = idx;
            while idx < bytes.len() && bytes[idx] != quote_char {
                idx += 1;
            }
            let raw_val = &attr_slice[val_start..idx];
            attrs.push((key.to_string(), unescape_xml(raw_val)));
            if idx < bytes.len() {
                idx += 1;
            }
        } else {
            let val_start = idx;
            while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            let raw_val = &attr_slice[val_start..idx];
            attrs.push((key.to_string(), unescape_xml(raw_val)));
        }
    }
    attrs
}

/// 反转义标准 XML / HTML 常见字符实体
pub(crate) fn unescape_xml(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..semi_idx];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        "nbsp" => Some("\u{00A0}".to_string()),
        "mdash" => Some("—".to_string()),
        "ndash" => Some("–".to_string()),
        "hellip" => Some("…".to_string()),
        "copy" => Some("©".to_string()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            char::from_u32(code).map(|ch| ch.to_string())
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            char::from_u32(code).map(|ch| ch.to_string())
        }
        _ => None,
    }
}

/// 转义 XML 文本与属性值中的保留字符
pub(crate) fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // 滤除 XML 1.0 非法控制字符（保留 \t \n \r）
            control if (control as u32) < 0x20 && !matches!(control, '\t' | '\n' | '\r') => {}
            normal => out.push(normal),
        }
    }
    out
}

/// 借内置 `office_oxide` 将旧二进制 `.doc / .xls / .ppt / .wps / .et / .dps` 转为内存 OOXML ZIP 字节
pub(crate) fn upgrade_legacy_to_ooxml_bytes(
    input: &str,
    alias_format: Option<office_oxide::DocumentFormat>,
    target_ext: &str,
) -> Result<Vec<u8>, String> {
    let doc = match alias_format {
        Some(fmt) => {
            let file =
                std::fs::File::open(input).map_err(|err| format!("读取旧版文档失败: {err}"))?;
            office_oxide::Document::from_reader(file, fmt)
        }
        None => office_oxide::Document::open(input),
    }
    .map_err(|err| format!("解析旧版文档失败（{err}）"))?;

    let temp_dir = crate::tools::make_temp_dir("", "zpack-oo-upgrade-")
        .map_err(|err| format!("创建临时转换目录失败: {err}"))?;
    let _cleanup = super::staged::RemoveTreeOnDrop::new(temp_dir.clone());
    let temp_file = temp_dir.join(format!("upgraded.{target_ext}"));
    doc.save_as(&temp_file)
        .map_err(|err| format!("升级旧版文档失败（{err}）"))?;
    std::fs::read(&temp_file).map_err(|err| format!("读取升级产物失败: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaced_xml_and_entities() {
        let doc = parse_xml(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <!-- comment -->
            <ofd:Page ID="1" Name="发票 &amp; 凭证">
              <ofd:Content>
                <ofd:TextCode X="12.5" Y="30">￥100&#x002E;00</ofd:TextCode>
                <![CDATA[<raw>]]>
              </ofd:Content>
            </ofd:Page>"#,
        )
        .expect("valid xml");
        assert_eq!(doc.local_name, "Page");
        assert_eq!(doc.attr("ID"), Some("1"));
        assert_eq!(doc.attr("Name"), Some("发票 & 凭证"));
        let mut codes = Vec::new();
        doc.collect_descendants("TextCode", &mut codes);
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].text_content(), "￥100.00");
        assert_eq!(doc.child("Content").expect("content").text_content().trim(), "￥100.00\n                <raw>");
    }
}
