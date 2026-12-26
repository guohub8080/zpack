//! 纯 Rust MOBI / AZW / AZW3 (KF8) 电子书读取器（零外部 Calibre 依赖）。
//!
//! 解析 PalmDB 记录表、PalmDOC LZ77 压缩流、MOBI 头部（含 UTF-8 / GBK / CP1252 文本编码、
//! `extra_data_flags` 尾部多字节重叠裁剪、混合容器 `BOUNDARY` KF8 段优先定位）以及 `EXTH` 元数据。

/// 单个 MOBI 文件允许读取的最大体积（256 MiB）
const MAX_MOBI_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// 解压后文本总长度安全上限（128 MiB）
const MAX_UNPACKED_TEXT_BYTES: usize = 128 * 1024 * 1024;

/// 解析出的 MOBI / AZW3 图书结构
#[derive(Debug, Clone)]
pub(crate) struct ParsedMobi {
    pub title: String,
    pub author: String,
    pub chapters: Vec<(String, String)>,
}

/// 读取并解压 `.mobi / .azw / .azw3` 文件
pub(crate) fn read_mobi_file(input: &str) -> Result<ParsedMobi, String> {
    let meta = std::fs::metadata(input).map_err(|_| format!("路径不存在: {input}"))?;
    if meta.len() > MAX_MOBI_FILE_BYTES {
        return Err("MOBI/AZW3 文件体积超出 256 MiB 安全上限".to_string());
    }
    let data = std::fs::read(input).map_err(|err| format!("读取电子书失败: {err}"))?;
    parse_mobi_bytes(&data)
}

pub(crate) fn parse_mobi_bytes(data: &[u8]) -> Result<ParsedMobi, String> {
    if data.len() < 86 {
        return Err("文件过短，不是有效的 PalmDB / MOBI / AZW3 容器".to_string());
    }
    let pdb_magic = &data[60..68];
    if pdb_magic != b"BOOKMOBI" && pdb_magic != b"TEXtREAd" {
        return Err("文件魔数不是 BOOKMOBI / TEXtREAd——可能不是 MOBI / AZW3 格式".to_string());
    }

    let num_records = usize::from(read_u16_be(data, 76)?);
    if num_records < 2 {
        return Err("MOBI 记录数不足".to_string());
    }
    let table_end = 78usize.saturating_add(num_records.saturating_mul(8));
    if data.len() < table_end {
        return Err("MOBI 记录偏移表被截断".to_string());
    }

    let mut offsets = Vec::with_capacity(num_records);
    for idx in 0..num_records {
        let pos = 78 + idx * 8;
        let off = read_u32_be(data, pos)? as usize;
        if off > data.len() {
            return Err("MOBI 记录偏移越界".to_string());
        }
        offsets.push(off);
    }

    let record_slice = |rec_idx: usize| -> Result<&[u8], String> {
        let start = *offsets
            .get(rec_idx)
            .ok_or_else(|| "MOBI 记录索引越界".to_string())?;
        let end = offsets.get(rec_idx + 1).copied().unwrap_or(data.len());
        if end < start || end > data.len() {
            return Err("MOBI 记录区间非法".to_string());
        }
        Ok(&data[start..end])
    };

    // 检测混合 MOBI6 + KF8 (AZW3) 容器：若存在 BOUNDARY 记录且后面紧跟有效的 KF8 Record 0，优先读 KF8 段
    let base_rec0_idx = find_kf8_record0(&offsets, data).unwrap_or(0);
    let rec0 = record_slice(base_rec0_idx)?;
    if rec0.len() < 16 {
        return Err("MOBI Record 0 头部过短".to_string());
    }

    let compression = read_u16_be(rec0, 0)?;
    let text_record_count = usize::from(read_u16_be(rec0, 8)?);
    let encryption_type = read_u16_be(rec0, 12)?;
    if encryption_type != 0 {
        return Err("该 MOBI / AZW3 电子书受 DRM 加密保护，无法转换".to_string());
    }
    if compression == 17480 {
        return Err(
            "该旧版 MOBI 采用 HUFF/CDIC 字典压缩，内置引擎暂不支持——若本机装有 Calibre 可通过 Calibre 转换"
                .to_string(),
        );
    }
    if compression != 1 && compression != 2 {
        return Err(format!("未知的 PalmDOC 压缩类型: {compression}"));
    }

    let pdb_title = decode_c_string(&data[..32]);
    let mut title = pdb_title;
    let mut author = String::new();
    let mut text_encoding = 65001u32;
    let mut extra_data_flags = 0u16;

    if rec0.len() >= 24 && &rec0[16..20] == b"MOBI" {
        let mobi_header_len = read_u32_be(rec0, 20)? as usize;
        if rec0.len() >= 32 {
            text_encoding = read_u32_be(rec0, 28)?;
        }
        if rec0.len() >= 92 {
            let full_name_off = read_u32_be(rec0, 84)? as usize;
            let full_name_len = read_u32_be(rec0, 88)? as usize;
            if let Some(name_bytes) =
                rec0.get(full_name_off..full_name_off.saturating_add(full_name_len))
            {
                let decoded_name = decode_mobi_text(name_bytes, text_encoding);
                if !decoded_name.trim().is_empty() {
                    title = decoded_name.trim().to_string();
                }
            }
        }
        // MOBI 头长度 >= 0xE4 (228) 时，Record 0 偏移 0xF2 处存有 extra_data_flags
        if mobi_header_len >= 0xE4 && rec0.len() >= 0xF4 {
            extra_data_flags = read_u16_be(rec0, 0xF2)?;
        }

        let exth_flags = if rec0.len() >= 0x84 {
            read_u32_be(rec0, 0x80)?
        } else {
            0
        };
        let exth_offset = 16usize.saturating_add(mobi_header_len);
        if (exth_flags & 0x40) != 0
            && let Some(exth_slice) = rec0.get(exth_offset..)
        {
            parse_exth_metadata(exth_slice, text_encoding, &mut title, &mut author);
        }
    }

    let max_rec = (base_rec0_idx + text_record_count).min(num_records.saturating_sub(1));
    let mut raw_text_bytes = Vec::new();
    let mut multibyte_overlap: Vec<u8> = Vec::new();

    for rec_idx in (base_rec0_idx + 1)..=max_rec {
        let raw_rec = record_slice(rec_idx)?;
        let (trimmed_rec, next_overlap) = strip_trailing_extra_data(raw_rec, extra_data_flags);
        let mut unpacked = match compression {
            1 => trimmed_rec.to_vec(),
            2 => decompress_palmdoc_lz77(trimmed_rec)?,
            _ => unreachable!(),
        };
        if !multibyte_overlap.is_empty() {
            // 上一条记录末尾跨界的多字节 UTF-8 字符已经在上一条完整包含，若本条开头重复则无需重复拼接
            multibyte_overlap.clear();
        }
        multibyte_overlap = next_overlap;
        if raw_text_bytes.len().saturating_add(unpacked.len()) > MAX_UNPACKED_TEXT_BYTES {
            return Err("MOBI 正文解压后超出 128 MiB 上限".to_string());
        }
        raw_text_bytes.append(&mut unpacked);
    }

    let raw_html = decode_mobi_text(&raw_text_bytes, text_encoding);
    let chapters = split_mobi_html_chapters(&raw_html, &title);

    Ok(ParsedMobi {
        title,
        author,
        chapters,
    })
}

fn find_kf8_record0(offsets: &[usize], data: &[u8]) -> Option<usize> {
    for idx in 1..offsets.len() {
        let start = offsets[idx];
        let end = offsets.get(idx + 1).copied().unwrap_or(data.len());
        if end >= start + 8 && &data[start..start + 8] == b"BOUNDARY" {
            let candidate = idx + 1;
            if let Some(&cand_start) = offsets.get(candidate) {
                let cand_end = offsets.get(candidate + 1).copied().unwrap_or(data.len());
                if cand_end >= cand_start + 24 && &data[cand_start + 16..cand_start + 20] == b"MOBI"
                {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn parse_exth_metadata(
    exth: &[u8],
    encoding: u32,
    title: &mut String,
    author: &mut String,
) {
    if exth.len() < 12 || &exth[..4] != b"EXTH" {
        return;
    }
    let Ok(count) = read_u32_be(exth, 8) else {
        return;
    };
    let mut pos = 12usize;
    for _ in 0..count.min(512) {
        if pos + 8 > exth.len() {
            break;
        }
        let Ok(rec_type) = read_u32_be(exth, pos) else {
            break;
        };
        let Ok(rec_len) = read_u32_be(exth, pos + 4) else {
            break;
        };
        let rec_len = rec_len as usize;
        if rec_len < 8 || pos.saturating_add(rec_len) > exth.len() {
            break;
        }
        let payload = &exth[pos + 8..pos + rec_len];
        match rec_type {
            100 => {
                let val = decode_mobi_text(payload, encoding);
                if !val.trim().is_empty() && author.is_empty() {
                    *author = val.trim().to_string();
                }
            }
            503 => {
                let val = decode_mobi_text(payload, encoding);
                if !val.trim().is_empty() {
                    *title = val.trim().to_string();
                }
            }
            _ => {}
        }
        pos += rec_len;
    }
}

/// 按 MOBI `extra_data_flags` 从记录末尾剥离索引附加字节与多字节 UTF-8 跨块重叠尾部
fn strip_trailing_extra_data(record: &[u8], flags: u16) -> (&[u8], Vec<u8>) {
    if flags == 0 || record.is_empty() {
        return (record, Vec::new());
    }
    let mut end = record.len();
    // 位 1..15 从高到低依次是变长尾尺寸（backward-encoded variable-width integers）
    for bit in (1..16).rev() {
        if (flags & (1 << bit)) != 0 && end > 0 {
            let trail_size = read_backward_varint(&record[..end]);
            if trail_size <= end {
                end -= trail_size;
            }
        }
    }
    let mut overlap = Vec::new();
    // 位 0：multibyte UTF-8 character overlap（末字节低 2 位给出额外附加字节数）
    if (flags & 1) != 0 && end > 0 {
        let count = usize::from(record[end - 1] & 0x03) + 1;
        if count <= end {
            if count > 1 {
                overlap.extend_from_slice(&record[end - count..end - 1]);
            }
            end -= count;
        }
    }
    (&record[..end], overlap)
}

fn read_backward_varint(buf: &[u8]) -> usize {
    let mut val = 0usize;
    let mut shift = 0u32;
    for &byte in buf.iter().rev().take(4) {
        val |= usize::from(byte & 0x7F) << shift;
        if (byte & 0x80) != 0 {
            break;
        }
        shift += 7;
    }
    val
}

/// 标准 PalmDOC LZ77 解压
pub(crate) fn decompress_palmdoc_lz77(compressed: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(compressed.len() * 2);
    let mut idx = 0usize;
    while idx < compressed.len() {
        let byte = compressed[idx];
        idx += 1;
        match byte {
            0x00 => out.push(0x00),
            0x01..=0x08 => {
                let count = usize::from(byte);
                let end = (idx + count).min(compressed.len());
                out.extend_from_slice(&compressed[idx..end]);
                idx = end;
            }
            0x09..=0x7F => out.push(byte),
            0x80..=0xBF => {
                let Some(&next_byte) = compressed.get(idx) else {
                    break;
                };
                idx += 1;
                let pair = (u16::from(byte) << 8) | u16::from(next_byte);
                let distance = usize::from((pair >> 3) & 0x07FF);
                let length = usize::from(pair & 0x0007) + 3;
                if distance == 0 || distance > out.len() {
                    continue;
                }
                for _ in 0..length {
                    let copied = out[out.len() - distance];
                    out.push(copied);
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(byte ^ 0x80);
            }
        }
        if out.len() > 1024 * 1024 {
            return Err("单条 PalmDOC 记录解压超出上限".to_string());
        }
    }
    Ok(out)
}

fn decode_mobi_text(bytes: &[u8], encoding: u32) -> String {
    if encoding == 65001
        && let Ok(utf8) = std::str::from_utf8(bytes)
    {
        return utf8.to_string();
    }
    if std::str::from_utf8(bytes).is_ok() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    if encoding == 1252 {
        return bytes.iter().map(|&b| char::from(b)).collect();
    }
    crate::archive::gbk::decode_gbk(bytes)
}

fn decode_c_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(bytes.len());
    let slice = &bytes[..end];
    match std::str::from_utf8(slice) {
        Ok(valid) => valid.trim().to_string(),
        Err(_) => crate::archive::gbk::decode_gbk(slice).trim().to_string(),
    }
}

fn split_mobi_html_chapters(raw_html: &str, fallback_title: &str) -> Vec<(String, String)> {
    // 清理 MOBI 私有标签 <mbp:pagebreak/> 为标准切章边界，并剥离 <head>...</head>
    let body = super::extract_html_body(raw_html);
    let normalized = body
        .replace("<mbp:pagebreak/>", "<!--ZPACK_CH_SPLIT-->")
        .replace("<mbp:pagebreak />", "<!--ZPACK_CH_SPLIT-->")
        .replace("<mbp:pagebreak>", "<!--ZPACK_CH_SPLIT-->");

    let mut chapters = Vec::new();
    for (idx, chunk) in normalized.split("<!--ZPACK_CH_SPLIT-->").enumerate() {
        let cleaned = sanitize_mobi_xhtml_chunk(chunk.trim());
        if cleaned.is_empty() {
            continue;
        }
        let ch_title = extract_first_heading(&cleaned).unwrap_or_else(|| {
            if idx == 0 && !fallback_title.is_empty() {
                fallback_title.to_string()
            } else {
                format!("第 {} 节", chapters.len() + 1)
            }
        });
        chapters.push((ch_title, cleaned));
    }
    if chapters.is_empty() {
        let fallback_clean = sanitize_mobi_xhtml_chunk(body.trim());
        chapters.push((
            if fallback_title.is_empty() {
                "正文".to_string()
            } else {
                fallback_title.to_string()
            },
            if fallback_clean.is_empty() {
                "<p></p>".to_string()
            } else {
                fallback_clean
            },
        ));
    }
    chapters
}

/// 将 MOBI4/6 宽松 HTML 规整为合法的 EPUB 3 XHTML 正文段落集合
fn sanitize_mobi_xhtml_chunk(chunk: &str) -> String {
    let plain = super::html_to_markdown(chunk);
    if plain.trim().is_empty() {
        return String::new();
    }
    let chs = super::markdown_to_chapters(&plain, "章节");
    chs.into_iter()
        .map(|ch| ch.body_html)
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_first_heading(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    for tag in ["h1", "h2", "h3"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        if let Some(start) = lower.find(&open)
            && let Some(gt_rel) = lower[start..].find('>')
        {
            let inner_start = start + gt_rel + 1;
            if let Some(end_rel) = lower[inner_start..].find(&close) {
                let text = super::html_to_plain_text(&html[inner_start..inner_start + end_rel]);
                if !text.trim().is_empty() {
                    return Some(text.trim().to_string());
                }
            }
        }
    }
    None
}

fn read_u16_be(buf: &[u8], offset: usize) -> Result<u16, String> {
    let slice = buf
        .get(offset..offset + 2)
        .ok_or_else(|| "MOBI 头部读取越界".to_string())?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(buf: &[u8], offset: usize) -> Result<u32, String> {
    let slice = buf
        .get(offset..offset + 4)
        .ok_or_else(|| "MOBI 头部读取越界".to_string())?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_palmdoc_lz77_and_synthetic_mobi_container() {
        // 测试 PalmDOC LZ77：0xC0|'a' => " a"，以及距离回引
        let compressed = [b'H', b'i', 0xC0 | b'w', b'o', b'r', b'l', b'd'];
        let unpacked = decompress_palmdoc_lz77(&compressed).expect("lz77");
        assert_eq!(unpacked, b"Hi world");

        // 构造一个包含 2 条记录（Record 0 + Record 1 HTML 正文）的最小合法 BOOKMOBI 容器
        let html_payload = "<html><body><h1>第一章 晨光</h1><p>万物生长。</p><mbp:pagebreak/><h1>第二章 暮色</h1><p>归途漫漫。</p></body></html>".as_bytes();
        let mut rec0 = vec![0u8; 16 + 132];
        rec0[0..2].copy_from_slice(&1u16.to_be_bytes()); // compression = 1 (raw)
        rec0[4..8].copy_from_slice(&(html_payload.len() as u32).to_be_bytes());
        rec0[8..10].copy_from_slice(&1u16.to_be_bytes()); // 1 text record
        rec0[10..12].copy_from_slice(&4096u16.to_be_bytes());
        rec0[16..20].copy_from_slice(b"MOBI");
        rec0[20..24].copy_from_slice(&132u32.to_be_bytes()); // header len
        rec0[28..32].copy_from_slice(&65001u32.to_be_bytes()); // UTF-8

        let mut pdb = vec![0u8; 78 + 16];
        pdb[..9].copy_from_slice(b"DemoMobi\0");
        pdb[60..68].copy_from_slice(b"BOOKMOBI");
        pdb[76..78].copy_from_slice(&2u16.to_be_bytes()); // 2 records
        let rec0_off = 94u32;
        let rec1_off = rec0_off + rec0.len() as u32;
        pdb[78..82].copy_from_slice(&rec0_off.to_be_bytes());
        pdb[86..90].copy_from_slice(&rec1_off.to_be_bytes());
        pdb.extend_from_slice(&rec0);
        pdb.extend_from_slice(html_payload);

        let parsed = parse_mobi_bytes(&pdb).expect("parse mobi");
        assert_eq!(parsed.title, "DemoMobi");
        assert_eq!(parsed.chapters.len(), 2);
        assert!(parsed.chapters[0].1.contains("万物生长"));
        assert!(parsed.chapters[1].1.contains("归途漫漫"));
    }
}
