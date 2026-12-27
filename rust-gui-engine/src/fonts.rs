//! 跨平台本机系统字体家族枚举：纯 Rust 标准库解析 TrueType / OpenType / TTC `name` 表，零第三方动态依赖。
//!
//! 全程按需 `Seek` 读取字体表头与 `name` 表区段（单文件读取不超过 64 KiB），进程内 `OnceLock` 缓存。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Serialize;

/// 递归扫描字体子目录的最大深度
const MAX_FONT_DIR_DEPTH: usize = 4;

/// 单个 `name` 表允许读入内存的最大字节数（256 KiB 防损坏字体放大内存）
const MAX_NAME_TABLE_BYTES: usize = 256 * 1024;

/// TTC 字体集合单文件最多枚举的子字体数
const MAX_TTC_SUBFONTS: usize = 64;

/// OpenType `sfnt` 单字体最大表记录数上限
const MAX_SFNT_TABLES: usize = 256;

/// OpenType `name` 表最大名称记录条数上限
const MAX_NAME_RECORDS: usize = 2048;

/// TrueType 字体集合魔数 `ttcf`
const TTCF_MAGIC: [u8; 4] = *b"ttcf";

/// `name` 表四字节标签
const NAME_TABLE_TAG: [u8; 4] = *b"name";

/// Name ID 1：传统字体家族名（Font Family Name）
const NAME_ID_FAMILY: u16 = 1;

/// Name ID 16：排版首选家族名（Typographic Family Name）
const NAME_ID_TYPOGRAPHIC_FAMILY: u16 = 16;

/// 前端字体下拉框使用的系统字体条目
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemFontEntry {
    /// CSS / Canvas `font-family` 首选家族名（优先英文标准名以保证跨内核匹配）
    pub family: String,
    /// 面向用户展示的名称（有中文/本地化名时优先展示中文名）
    pub display_name: String,
    /// 是否包含中日韩汉字家族名（排序置顶便于中文用户检索）
    pub is_cjk: bool,
}

/// 枚举本机已安装的所有可用系统字体家族（结果进程级缓存）
pub fn list_system_fonts() -> Vec<SystemFontEntry> {
    static CACHED_FONTS: OnceLock<Vec<SystemFontEntry>> = OnceLock::new();
    CACHED_FONTS.get_or_init(scan_all_system_fonts).clone()
}

fn scan_all_system_fonts() -> Vec<SystemFontEntry> {
    let mut font_files: Vec<PathBuf> = Vec::new();
    for root_dir in platform_font_directories() {
        collect_font_files(&root_dir, 0, &mut font_files);
    }

    // 以归一化小写英文名或展示名去重
    let mut merged: BTreeMap<String, SystemFontEntry> = BTreeMap::new();
    for file_path in font_files {
        for parsed in extract_families_from_font_file(&file_path) {
            let dedup_key = parsed.family.to_lowercase();
            merged
                .entry(dedup_key)
                .and_modify(|existing| {
                    if !existing.is_cjk && parsed.is_cjk {
                        *existing = parsed.clone();
                    }
                })
                .or_insert(parsed);
        }
    }

    let mut entries: Vec<SystemFontEntry> = merged.into_values().collect();
    entries.sort_by(|left, right| {
        right
            .is_cjk
            .cmp(&left.is_cjk)
            .then_with(|| left.display_name.to_lowercase().cmp(&right.display_name.to_lowercase()))
    });
    entries
}

/// 各宿主操作系统标准字体安装目录（全链路采用 `PathBuf` 与 `std::env::home_dir`）
fn platform_font_directories() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();

    #[cfg(windows)]
    {
        if let Some(windir) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(windir).join("Fonts"));
        } else {
            dirs.push(PathBuf::from("C:\\Windows").join("Fonts"));
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local_app_data)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        let sys_fonts = PathBuf::from("/System").join("Library").join("Fonts");
        dirs.push(sys_fonts.join("Supplemental"));
        dirs.push(sys_fonts);
        dirs.push(PathBuf::from("/Library").join("Fonts"));
        if let Some(home) = std::env::home_dir() {
            dirs.push(home.join("Library").join("Fonts"));
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        dirs.push(PathBuf::from("/usr").join("share").join("fonts"));
        dirs.push(
            PathBuf::from("/usr")
                .join("local")
                .join("share")
                .join("fonts"),
        );
        if let Some(home) = std::env::home_dir() {
            dirs.push(home.join(".local").join("share").join("fonts"));
            dirs.push(home.join(".fonts"));
        }
    }

    dirs
}

fn collect_font_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_FONT_DIR_DEPTH || !dir.is_dir() {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_font_files(&path, depth + 1, out);
        } else if file_type.is_file() && is_supported_font_extension(&path) {
            out.push(path);
        }
    }
}

fn is_supported_font_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|os| os.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "ttf" | "otf" | "ttc" | "otc"
    )
}

fn read_u16_be(buf: &[u8], offset: usize) -> Option<u16> {
    let slice = buf.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(buf: &[u8], offset: usize) -> Option<u32> {
    let slice = buf.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn contains_cjk_char(text: &str) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        (0x4E00..=0x9FFF).contains(&code)
            || (0x3400..=0x4DBF).contains(&code)
            || (0x3040..=0x30FF).contains(&code)
            || (0xAC00..=0xD7AF).contains(&code)
    })
}

fn is_usable_family_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() < 2 {
        return false;
    }
    // 跳过 macOS/Windows 隐藏 UI 内部字体（以 `.` 或 `@` 竖排变体开头）与纯图标符号字体
    if trimmed.starts_with('.') || trimmed.starts_with('@') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let blocked = [
        "marlett",
        "webdings",
        "wingdings",
        "hololens mdl2",
        "segoe mdl2",
        "segoe fluent icons",
        "apple color emoji",
        "apple symbols",
        "noto color emoji",
    ];
    if blocked.iter().any(|kw| lower.contains(kw)) {
        return false;
    }
    !trimmed.chars().any(char::is_control)
}

fn extract_families_from_font_file(path: &Path) -> Vec<SystemFontEntry> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let mut header = [0_u8; 16];
    if file.read_exact(&mut header).is_err() {
        return Vec::new();
    }

    let mut dir_offsets: Vec<u64> = Vec::new();
    if header[0..4] == TTCF_MAGIC {
        let count = read_u32_be(&header, 8).unwrap_or(0) as usize;
        let capped = count.min(MAX_TTC_SUBFONTS);
        if capped == 0 {
            return Vec::new();
        }
        let mut offsets_buf = vec![0_u8; capped * 4];
        if file.seek(SeekFrom::Start(12)).is_err() || file.read_exact(&mut offsets_buf).is_err() {
            return Vec::new();
        }
        for idx in 0..capped {
            if let Some(off) = read_u32_be(&offsets_buf, idx * 4) {
                dir_offsets.push(u64::from(off));
            }
        }
    } else {
        dir_offsets.push(0);
    }

    let mut results = Vec::new();
    for dir_off in dir_offsets {
        if let Some(entry) = parse_single_sfnt_family(&mut file, dir_off)
            && !results
                .iter()
                .any(|item: &SystemFontEntry| item.family.eq_ignore_ascii_case(&entry.family))
        {
            results.push(entry);
        }
    }
    results
}

fn parse_single_sfnt_family(file: &mut File, dir_offset: u64) -> Option<SystemFontEntry> {
    let mut sfnt_hdr = [0_u8; 12];
    file.seek(SeekFrom::Start(dir_offset)).ok()?;
    file.read_exact(&mut sfnt_hdr).ok()?;

    let num_tables = (read_u16_be(&sfnt_hdr, 4)? as usize).min(MAX_SFNT_TABLES);
    if num_tables == 0 {
        return None;
    }

    let mut table_dir = vec![0_u8; num_tables * 16];
    file.read_exact(&mut table_dir).ok()?;

    let mut name_table_pos: Option<(u64, usize)> = None;
    for idx in 0..num_tables {
        let base = idx * 16;
        if table_dir[base..base + 4] == NAME_TABLE_TAG {
            let offset = u64::from(read_u32_be(&table_dir, base + 8)?);
            let length = read_u32_be(&table_dir, base + 12)? as usize;
            if length >= 6 {
                name_table_pos = Some((offset, length.min(MAX_NAME_TABLE_BYTES)));
            }
            break;
        }
    }

    let (table_offset, table_len) = name_table_pos?;
    let mut name_buf = vec![0_u8; table_len];
    file.seek(SeekFrom::Start(table_offset)).ok()?;
    file.read_exact(&mut name_buf).ok()?;

    parse_name_table_bytes(&name_buf)
}

/// 从 OpenType `name` 表原始字节提取英文标准家族名与中文/本地化展示名
pub fn parse_name_table_bytes(name_buf: &[u8]) -> Option<SystemFontEntry> {
    let record_count = (read_u16_be(name_buf, 2)? as usize).min(MAX_NAME_RECORDS);
    let string_storage_offset = read_u16_be(name_buf, 4)? as usize;

    let mut typo_en: Option<String> = None;
    let mut typo_zh: Option<String> = None;
    let mut fam_en: Option<String> = None;
    let mut fam_zh: Option<String> = None;
    let mut fallback_any: Option<String> = None;

    for idx in 0..record_count {
        let rec_base = 6 + idx * 12;
        if rec_base + 12 > name_buf.len() {
            break;
        }
        let platform_id = read_u16_be(name_buf, rec_base)?;
        let encoding_id = read_u16_be(name_buf, rec_base + 2)?;
        let language_id = read_u16_be(name_buf, rec_base + 4)?;
        let name_id = read_u16_be(name_buf, rec_base + 6)?;
        if name_id != NAME_ID_FAMILY && name_id != NAME_ID_TYPOGRAPHIC_FAMILY {
            continue;
        }
        let byte_len = read_u16_be(name_buf, rec_base + 8)? as usize;
        let str_rel_off = read_u16_be(name_buf, rec_base + 10)? as usize;
        let str_start = string_storage_offset.checked_add(str_rel_off)?;
        let str_end = str_start.checked_add(byte_len)?;
        let Some(raw_bytes) = name_buf.get(str_start..str_end) else {
            continue;
        };

        let decoded = decode_name_record_string(platform_id, encoding_id, raw_bytes)?;
        let cleaned = decoded.trim().to_owned();
        if !is_usable_family_name(&cleaned) {
            continue;
        }

        let is_chinese_lang = matches!(
            language_id,
            0x0804 | 0x0404 | 0x0C04 | 0x1004 | 0x1404
        ) || contains_cjk_char(&cleaned);
        let is_english_lang =
            (platform_id == 3 && language_id == 0x0409) || (platform_id == 1 && language_id == 0);

        if name_id == NAME_ID_TYPOGRAPHIC_FAMILY {
            if is_chinese_lang && typo_zh.is_none() {
                typo_zh = Some(cleaned.clone());
            } else if is_english_lang && typo_en.is_none() {
                typo_en = Some(cleaned.clone());
            }
        } else if name_id == NAME_ID_FAMILY {
            if is_chinese_lang && fam_zh.is_none() {
                fam_zh = Some(cleaned.clone());
            } else if is_english_lang && fam_en.is_none() {
                fam_en = Some(cleaned.clone());
            }
        }
        if fallback_any.is_none() {
            fallback_any = Some(cleaned);
        }
    }

    let english = typo_en.or(fam_en);
    let chinese = typo_zh.or(fam_zh);

    let family = english
        .clone()
        .or_else(|| chinese.clone())
        .or(fallback_any)?;
    let display_name = chinese.unwrap_or_else(|| family.clone());
    let is_cjk = contains_cjk_char(&display_name) || contains_cjk_char(&family);

    Some(SystemFontEntry {
        family,
        display_name,
        is_cjk,
    })
}

fn decode_name_record_string(
    platform_id: u16,
    encoding_id: u16,
    raw_bytes: &[u8],
) -> Option<String> {
    // Platform 0 (Unicode) 或 Platform 3 (Windows Unicode BMP / UCS-4) 均为 UTF-16BE
    if platform_id == 0 || (platform_id == 3 && matches!(encoding_id, 1 | 10)) {
        if raw_bytes.len() < 2 || !raw_bytes.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<u16> = raw_bytes
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16(&units).ok();
    }
    // Platform 1 (Macintosh Roman ASCII 子集)
    if platform_id == 1 && encoding_id == 0 && raw_bytes.iter().all(|b| *b >= 0x20 && *b < 0x7F) {
        return std::str::from_utf8(raw_bytes).ok().map(str::to_owned);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_utf16be_name_table_with_english_and_chinese() {
        let en_utf16: Vec<u8> = "MiSans"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let zh_utf16: Vec<u8> = "小米兰亭"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();

        let string_offset: u16 = 6 + 2 * 12;
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&0_u16.to_be_bytes());
        buf.extend_from_slice(&2_u16.to_be_bytes());
        buf.extend_from_slice(&string_offset.to_be_bytes());

        // Record 0: Windows English Family Name
        buf.extend_from_slice(&3_u16.to_be_bytes());
        buf.extend_from_slice(&1_u16.to_be_bytes());
        buf.extend_from_slice(&0x0409_u16.to_be_bytes());
        buf.extend_from_slice(&NAME_ID_FAMILY.to_be_bytes());
        buf.extend_from_slice(&(en_utf16.len() as u16).to_be_bytes());
        buf.extend_from_slice(&0_u16.to_be_bytes());

        // Record 1: Windows Simplified Chinese Family Name
        buf.extend_from_slice(&3_u16.to_be_bytes());
        buf.extend_from_slice(&1_u16.to_be_bytes());
        buf.extend_from_slice(&0x0804_u16.to_be_bytes());
        buf.extend_from_slice(&NAME_ID_FAMILY.to_be_bytes());
        buf.extend_from_slice(&(zh_utf16.len() as u16).to_be_bytes());
        buf.extend_from_slice(&(en_utf16.len() as u16).to_be_bytes());

        buf.extend_from_slice(&en_utf16);
        buf.extend_from_slice(&zh_utf16);

        let parsed = parse_name_table_bytes(&buf).expect("应成功解析中英双语家族名");
        assert_eq!(parsed.family, "MiSans");
        assert_eq!(parsed.display_name, "小米兰亭");
        assert!(parsed.is_cjk);
    }
}
