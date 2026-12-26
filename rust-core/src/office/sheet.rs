//! 纯 Rust 电子表格互转与文档表格提取引擎（零外部 Office 依赖）：
//! - 读取：`XLSX / XLSM / XLTX / XLS / ET / ODS / CSV / TSV / JSON / Markdown` 及从 `DOCX / DOC / WPS / HTML` 提取表格
//! - 写出：`XLSX / ODS / CSV / TSV / JSON / Markdown / HTML`

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Cursor, Read, Seek, Write};
use std::path::Path;

use office_oxide::DocumentFormat;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::contract::gopath;
use crate::contract::json::Json;

use super::staged::StagedOutput;
use super::xml_lite::{
    XmlNode, decode_xml_bytes, escape_xml, read_zip_entry_bytes, read_zip_xml,
    upgrade_legacy_to_ooxml_bytes,
};

/// ODS 重复空列展开上限（防止 16384 尾随空列膨胀内存）
const MAX_ODS_REPEATED_COLS: usize = 256;

/// ODS 重复行展开上限
const MAX_ODS_REPEATED_ROWS: usize = 64;

/// 单个工作表允许的最大列下标（对应 Excel XFD 16384 列）
const MAX_SHEET_COLUMNS: usize = 16_384;

/// 表格转换选项
#[derive(Debug, Clone, Default)]
pub struct SheetOptions {
    /// 指定只导出某个工作表（按名称或从 1 开始的序号；空串表示导出全部或首表）
    pub sheet_selector: String,
    /// CSV 输出是否关闭 UTF-8 BOM（默认开启 BOM 以便 Windows Excel 直接打开中文不乱码）
    pub no_bom: bool,
    /// JSON 输出是否强制采用二维数组形态（默认按首行表头输出对象数组）
    pub json_array: bool,
}

/// 表格转换结果报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetReport {
    pub input: String,
    pub output: String,
    pub source_format: String,
    pub target_format: String,
    pub sheet_count: usize,
    pub row_count: usize,
    pub size_bytes: u64,
}

impl SheetReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("source_format", Json::str(self.source_format.clone())),
            ("target_format", Json::str(self.target_format.clone())),
            ("sheet_count", Json::Int(self.sheet_count as i64)),
            ("row_count", Json::Int(self.row_count as i64)),
            (
                "size_bytes",
                Json::Int(i64::try_from(self.size_bytes).unwrap_or(i64::MAX)),
            ),
        ])
    }
}

/// 单元格语义值
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CellValue {
    Empty,
    Text(String),
    Number(f64),
    Bool(bool),
}

impl CellValue {
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            CellValue::Empty => true,
            CellValue::Text(text) => text.is_empty(),
            CellValue::Number(_) | CellValue::Bool(_) => false,
        }
    }

    pub(crate) fn display_text(&self) -> String {
        match self {
            CellValue::Empty => String::new(),
            CellValue::Text(text) => text.clone(),
            CellValue::Number(num) => format_number(*num),
            CellValue::Bool(flag) => {
                if *flag {
                    "TRUE".to_string()
                } else {
                    "FALSE".to_string()
                }
            }
        }
    }
}

/// 单张工作表
#[derive(Debug, Clone)]
pub(crate) struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<CellValue>>,
}

/// 内存工作簿
#[derive(Debug, Clone)]
pub(crate) struct Workbook {
    pub sheets: Vec<Sheet>,
}

/// 执行纯 Rust 电子表格互转或文档表格提取
pub fn convert_sheet(
    input: &str,
    output: &str,
    options: &SheetOptions,
) -> Result<SheetReport, String> {
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }
    let input_ext = normalized_ext(input);
    let output_ext = normalized_ext(output);
    if !is_supported_output_ext(&output_ext) {
        return Err(format!(
            "不支持的表格输出格式：.{output_ext}（支持 .xlsx / .ods / .csv / .tsv / .json / .md / .html）"
        ));
    }

    let mut workbook = read_workbook(input, &input_ext)?;
    if !options.sheet_selector.trim().is_empty() {
        workbook.sheets = select_sheets(workbook.sheets, options.sheet_selector.trim())?;
    }
    if workbook.sheets.is_empty() {
        return Err("输入文档中未找到可导出的表格数据".to_string());
    }

    let total_rows: usize = workbook.sheets.iter().map(|sheet| sheet.rows.len()).sum();
    let sheet_count = workbook.sheets.len();

    let staged = StagedOutput::new(output);
    write_workbook(&workbook, Path::new(staged.temp_path()), &output_ext, options)?;
    staged.commit()?;

    let size_bytes = std::fs::metadata(output).map_or(0, |meta| meta.len());
    Ok(SheetReport {
        input: input.to_string(),
        output: output.to_string(),
        source_format: input_ext,
        target_format: output_ext,
        sheet_count,
        row_count: total_rows,
        size_bytes,
    })
}

fn normalized_ext(path: &str) -> String {
    let raw = gopath::ext(path).trim_start_matches('.').to_ascii_lowercase();
    match raw.as_str() {
        "markdown" => "md".to_string(),
        "htm" => "html".to_string(),
        other => other.to_string(),
    }
}

fn is_supported_output_ext(ext: &str) -> bool {
    matches!(ext, "xlsx" | "ods" | "csv" | "tsv" | "json" | "md" | "html")
}

/// 读取任意支持的表格或含表文档为内存 [`Workbook`]
pub(crate) fn read_workbook(input: &str, input_ext: &str) -> Result<Workbook, String> {
    match input_ext {
        "xlsx" | "xlsm" | "xltx" | "xltm" => {
            let file = File::open(input).map_err(|err| format!("读取失败: {err}"))?;
            read_xlsx_from_reader(file)
        }
        "xls" | "et" => read_legacy_xls(input, input_ext == "et"),
        "ods" => {
            let file = File::open(input).map_err(|err| format!("读取失败: {err}"))?;
            read_ods_from_reader(file)
        }
        "csv" => {
            let raw = std::fs::read(input).map_err(|err| format!("读取 CSV 失败: {err}"))?;
            let text = decode_xml_bytes(&raw);
            Ok(Workbook {
                sheets: vec![Sheet {
                    name: default_sheet_name(input),
                    rows: parse_delimited(&text, ','),
                }],
            })
        }
        "tsv" => {
            let raw = std::fs::read(input).map_err(|err| format!("读取 TSV 失败: {err}"))?;
            let text = decode_xml_bytes(&raw);
            Ok(Workbook {
                sheets: vec![Sheet {
                    name: default_sheet_name(input),
                    rows: parse_delimited(&text, '\t'),
                }],
            })
        }
        "json" => {
            let raw = std::fs::read(input).map_err(|err| format!("读取 JSON 失败: {err}"))?;
            let text = decode_xml_bytes(&raw);
            parse_json_workbook(&text, &default_sheet_name(input))
        }
        "md" => {
            let raw = std::fs::read(input).map_err(|err| format!("读取 Markdown 失败: {err}"))?;
            let text = decode_xml_bytes(&raw);
            parse_markdown_tables(&text)
        }
        "docx" | "docm" | "dotx" | "dotm" => {
            let file = File::open(input).map_err(|err| format!("读取 DOCX 失败: {err}"))?;
            extract_docx_tables_from_reader(file)
        }
        "doc" | "wps" => extract_legacy_doc_tables(input, input_ext == "wps"),
        "html" => {
            let raw = std::fs::read(input).map_err(|err| format!("读取 HTML 失败: {err}"))?;
            let text = decode_xml_bytes(&raw);
            extract_html_tables(&text)
        }
        _ => Err(format!(
            "不支持的表格输入格式：.{input_ext}（支持 .xlsx/.xls/.et/.ods/.csv/.tsv/.json/.md/.docx/.doc/.wps/.html）"
        )),
    }
}

fn default_sheet_name(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Sheet1")
        .trim();
    sanitize_sheet_title(if stem.is_empty() { "Sheet1" } else { stem })
}

fn sanitize_sheet_title(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if matches!(ch, ':' | '\\' | '/' | '?' | '*' | '[' | ']') || ch.is_control() {
                '_'
            } else {
                ch
            }
        })
        .take(31)
        .collect();
    if cleaned.trim().is_empty() {
        "Sheet1".to_string()
    } else {
        cleaned
    }
}

fn select_sheets(sheets: Vec<Sheet>, selector: &str) -> Result<Vec<Sheet>, String> {
    if let Some(matched) = sheets
        .iter()
        .find(|sheet| sheet.name.eq_ignore_ascii_case(selector))
    {
        return Ok(vec![matched.clone()]);
    }
    if let Ok(one_based) = selector.parse::<usize>()
        && one_based >= 1
        && one_based <= sheets.len()
    {
        return Ok(vec![sheets[one_based - 1].clone()]);
    }
    Err(format!("未找到指定的工作表：{selector}"))
}

// ── 旧版 XLS / DOC 经内置 office_oxide 升级到内存 OOXML 再解析 ──

fn read_legacy_xls(input: &str, is_wps_alias: bool) -> Result<Workbook, String> {
    let alias_fmt = is_wps_alias.then_some(DocumentFormat::Xls);
    let bytes = upgrade_legacy_to_ooxml_bytes(input, alias_fmt, "xlsx")?;
    read_xlsx_from_reader(Cursor::new(bytes))
}

fn extract_legacy_doc_tables(input: &str, is_wps_alias: bool) -> Result<Workbook, String> {
    let alias_fmt = is_wps_alias.then_some(DocumentFormat::Doc);
    let bytes = upgrade_legacy_to_ooxml_bytes(input, alias_fmt, "docx")?;
    extract_docx_tables_from_reader(Cursor::new(bytes))
}

// ── XLSX 读取 ──

pub(crate) fn read_xlsx_from_reader<R: Read + Seek>(reader: R) -> Result<Workbook, String> {
    let mut archive =
        ZipArchive::new(reader).map_err(|err| format!("无法作为 XLSX 包打开: {err}"))?;

    let shared_strings = parse_xlsx_shared_strings(&mut archive);
    let date_style_indices = parse_xlsx_date_styles(&mut archive);
    let sheet_entries = parse_xlsx_sheet_list(&mut archive)?;

    let mut sheets = Vec::with_capacity(sheet_entries.len());
    for (sheet_title, entry_path) in sheet_entries {
        if let Ok(sheet_xml) = read_zip_xml(&mut archive, &entry_path) {
            let rows = parse_xlsx_worksheet(&sheet_xml, &shared_strings, &date_style_indices);
            sheets.push(Sheet {
                name: sheet_title,
                rows,
            });
        }
    }
    Ok(Workbook { sheets })
}

fn parse_xlsx_shared_strings<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Vec<String> {
    let Ok(root) = read_zip_xml(archive, "xl/sharedStrings.xml") else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for si_node in root.child_elements() {
        if !si_node.local_name.eq_ignore_ascii_case("si") {
            continue;
        }
        let mut text_nodes = Vec::new();
        si_node.collect_descendants("t", &mut text_nodes);
        let mut combined = String::new();
        for t_node in text_nodes {
            combined.push_str(&t_node.text_content());
        }
        items.push(combined);
    }
    items
}

fn parse_xlsx_date_styles<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Vec<bool> {
    let Ok(styles_root) = read_zip_xml(archive, "xl/styles.xml") else {
        return Vec::new();
    };
    let mut custom_date_fmts: HashMap<u32, bool> = HashMap::new();
    if let Some(num_fmts) = styles_root.child("numFmts") {
        for fmt_node in num_fmts.child_elements() {
            if let (Some(id_str), Some(code)) = (fmt_node.attr("numFmtId"), fmt_node.attr("formatCode"))
                && let Ok(fmt_id) = id_str.parse::<u32>()
            {
                custom_date_fmts.insert(fmt_id, looks_like_date_format_code(code));
            }
        }
    }
    let mut result = Vec::new();
    if let Some(cell_xfs) = styles_root.child("cellXfs") {
        for xf_node in cell_xfs.child_elements() {
            if !xf_node.local_name.eq_ignore_ascii_case("xf") {
                continue;
            }
            let fmt_id = xf_node
                .attr("numFmtId")
                .and_then(|val| val.parse::<u32>().ok())
                .unwrap_or(0);
            let is_date = is_builtin_excel_date_fmt(fmt_id)
                || custom_date_fmts.get(&fmt_id).copied().unwrap_or(false);
            result.push(is_date);
        }
    }
    result
}

fn is_builtin_excel_date_fmt(fmt_id: u32) -> bool {
    matches!(fmt_id, 14..=22 | 27..=36 | 45..=47 | 50..=58)
}

fn looks_like_date_format_code(code: &str) -> bool {
    // 剔除引号内字面量与颜色前缀如 [Red]
    let mut stripped = String::new();
    let mut in_quotes = false;
    let mut in_brackets = false;
    for ch in code.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if in_quotes {
            continue;
        }
        if ch == '[' {
            in_brackets = true;
            continue;
        }
        if ch == ']' {
            in_brackets = false;
            continue;
        }
        if !in_brackets {
            stripped.push(ch.to_ascii_lowercase());
        }
    }
    let has_date_token = stripped.contains('y') || stripped.contains('d') || stripped.contains("h:");
    let has_numeric_token = stripped.contains('#') || stripped.contains('0');
    has_date_token && !has_numeric_token
}

fn parse_xlsx_sheet_list<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Vec<(String, String)>, String> {
    let wb_xml = read_zip_xml(archive, "xl/workbook.xml")?;
    let mut rel_map: HashMap<String, String> = HashMap::new();
    if let Ok(rels_xml) = read_zip_xml(archive, "xl/_rels/workbook.xml.rels") {
        for rel in rels_xml.child_elements() {
            if let (Some(rel_id), Some(target)) = (rel.attr("Id"), rel.attr("Target")) {
                let normalized = if let Some(stripped) = target.strip_prefix('/') {
                    stripped.to_string()
                } else if target.starts_with("xl/") {
                    target.to_string()
                } else {
                    format!("xl/{target}")
                };
                rel_map.insert(rel_id.to_string(), normalized);
            }
        }
    }

    let mut list = Vec::new();
    let mut sheet_nodes = Vec::new();
    wb_xml.collect_descendants("sheet", &mut sheet_nodes);
    for (idx, node) in sheet_nodes.into_iter().enumerate() {
        let name = node
            .attr("name")
            .map(str::to_string)
            .unwrap_or_else(|| format!("Sheet{}", idx + 1));
        let rel_id = node.attr("id").unwrap_or("");
        let target = rel_map
            .get(rel_id)
            .cloned()
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", idx + 1));
        list.push((name, target));
    }
    Ok(list)
}

fn parse_xlsx_worksheet(
    sheet_xml: &XmlNode,
    shared_strings: &[String],
    date_styles: &[bool],
) -> Vec<Vec<CellValue>> {
    let Some(sheet_data) = sheet_xml.child("sheetData") else {
        return Vec::new();
    };
    let mut row_map: BTreeMap<usize, Vec<CellValue>> = BTreeMap::new();
    let mut next_row_idx = 0usize;

    for row_node in sheet_data.child_elements() {
        if !row_node.local_name.eq_ignore_ascii_case("row") {
            continue;
        }
        let row_idx = row_node
            .attr("r")
            .and_then(|val| val.parse::<usize>().ok())
            .and_then(|one_based| one_based.checked_sub(1))
            .unwrap_or(next_row_idx);
        next_row_idx = row_idx + 1;

        let mut cells: Vec<CellValue> = Vec::new();
        let mut next_col_idx = 0usize;
        for cell_node in row_node.child_elements() {
            if !cell_node.local_name.eq_ignore_ascii_case("c") {
                continue;
            }
            let col_idx = cell_node
                .attr("r")
                .and_then(parse_a1_column_index)
                .unwrap_or(next_col_idx)
                .min(MAX_SHEET_COLUMNS);
            next_col_idx = col_idx + 1;

            let cell_val = decode_xlsx_cell(cell_node, shared_strings, date_styles);
            if cells.len() <= col_idx {
                cells.resize(col_idx + 1, CellValue::Empty);
            }
            cells[col_idx] = cell_val;
        }
        trim_trailing_empty_cells(&mut cells);
        row_map.insert(row_idx, cells);
    }

    let Some((&max_row, _)) = row_map.iter().next_back() else {
        return Vec::new();
    };
    let mut rows = Vec::with_capacity(max_row.min(100_000) + 1);
    for row_idx in 0..=max_row.min(200_000) {
        rows.push(row_map.remove(&row_idx).unwrap_or_default());
    }
    trim_trailing_empty_rows(&mut rows);
    rows
}

fn decode_xlsx_cell(
    cell_node: &XmlNode,
    shared_strings: &[String],
    date_styles: &[bool],
) -> CellValue {
    let cell_type = cell_node.attr("t").unwrap_or("");
    let style_idx = cell_node
        .attr("s")
        .and_then(|val| val.parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    let is_date_style = date_styles.get(style_idx).copied().unwrap_or(false);

    match cell_type {
        "s" => {
            let idx = cell_node
                .child("v")
                .and_then(|val| val.text_content().trim().parse::<usize>().ok());
            match idx.and_then(|pos| shared_strings.get(pos)) {
                Some(text) => CellValue::Text(text.clone()),
                None => CellValue::Empty,
            }
        }
        "inlineStr" => {
            let mut text_nodes = Vec::new();
            cell_node.collect_descendants("t", &mut text_nodes);
            let mut combined = String::new();
            for node in text_nodes {
                combined.push_str(&node.text_content());
            }
            if combined.is_empty() {
                CellValue::Empty
            } else {
                CellValue::Text(combined)
            }
        }
        "b" => {
            let raw = cell_node
                .child("v")
                .map(|val| val.text_content())
                .unwrap_or_default();
            CellValue::Bool(raw.trim() == "1" || raw.trim().eq_ignore_ascii_case("true"))
        }
        "str" | "e" => {
            let raw = cell_node
                .child("v")
                .map(|val| val.text_content())
                .unwrap_or_default();
            if raw.is_empty() {
                CellValue::Empty
            } else {
                CellValue::Text(raw)
            }
        }
        _ => {
            let Some(v_node) = cell_node.child("v") else {
                return CellValue::Empty;
            };
            let raw = v_node.text_content();
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return CellValue::Empty;
            }
            if let Ok(number) = trimmed.parse::<f64>() {
                if is_date_style && let Some(date_str) = excel_serial_to_iso_string(number) {
                    return CellValue::Text(date_str);
                }
                CellValue::Number(number)
            } else {
                CellValue::Text(trimmed.to_string())
            }
        }
    }
}

fn parse_a1_column_index(cell_ref: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut saw_alpha = false;
    for byte in cell_ref.bytes() {
        if byte.is_ascii_alphabetic() {
            saw_alpha = true;
            let digit = usize::from(byte.to_ascii_uppercase() - b'A') + 1;
            col = col.checked_mul(26)?.checked_add(digit)?;
        } else {
            break;
        }
    }
    saw_alpha.then(|| col.saturating_sub(1))
}

fn column_index_to_a1(mut col_idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = (col_idx % 26) as u8;
        chars.push(char::from(b'A' + rem));
        if col_idx < 26 {
            break;
        }
        col_idx = col_idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// 将 Excel 1900 序列号（含 1900-02-29 历史闰年偏置兼容）格式化为 ISO 日期/时间串
fn excel_serial_to_iso_string(serial: f64) -> Option<String> {
    if !serial.is_finite() || !(0.0..=2_958_465.0).contains(&serial) {
        return None;
    }
    let whole_days = serial.floor() as i64;
    let frac = serial - (whole_days as f64);
    let total_seconds = (frac * 86_400.0).round() as i64;

    if whole_days == 0 {
        let hours = (total_seconds / 3600) % 24;
        let minutes = (total_seconds % 3600) / 60;
        let seconds = total_seconds % 60;
        return Some(format!("{hours:02}:{minutes:02}:{seconds:02}"));
    }

    // Excel 序列号 1 = 1900-01-01，且把不存在的 1900-02-29 算作第 60 天
    let adjusted_days = if whole_days > 60 {
        whole_days - 2
    } else {
        whole_days - 1
    };
    let base_date = chrono::NaiveDate::from_ymd_opt(1900, 1, 1)?;
    let target_date = base_date.checked_add_signed(chrono::Duration::days(adjusted_days))?;
    if total_seconds > 0 && total_seconds < 86_400 {
        let hours = total_seconds / 3600;
        let minutes = (total_seconds % 3600) / 60;
        let seconds = total_seconds % 60;
        Some(format!(
            "{} {:02}:{:02}:{:02}",
            target_date.format("%Y-%m-%d"),
            hours,
            minutes,
            seconds
        ))
    } else {
        Some(target_date.format("%Y-%m-%d").to_string())
    }
}

// ── ODS 读取 ──

fn read_ods_from_reader<R: Read + Seek>(reader: R) -> Result<Workbook, String> {
    let mut archive =
        ZipArchive::new(reader).map_err(|err| format!("无法作为 ODS 包打开: {err}"))?;
    let content_xml = read_zip_xml(&mut archive, "content.xml")?;
    let mut table_nodes = Vec::new();
    content_xml.collect_descendants("table", &mut table_nodes);

    let mut sheets = Vec::new();
    for (idx, table_node) in table_nodes.into_iter().enumerate() {
        let name = table_node
            .attr("name")
            .map(str::to_string)
            .unwrap_or_else(|| format!("Sheet{}", idx + 1));
        let mut rows = Vec::new();
        for row_node in table_node.child_elements() {
            if !row_node.local_name.eq_ignore_ascii_case("table-row") {
                continue;
            }
            let row_repeat = row_node
                .attr("number-rows-repeated")
                .and_then(|val| val.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, MAX_ODS_REPEATED_ROWS);
            let mut row_cells = Vec::new();
            for cell_node in row_node.child_elements() {
                if !cell_node.local_name.eq_ignore_ascii_case("table-cell") {
                    continue;
                }
                let col_repeat = cell_node
                    .attr("number-columns-repeated")
                    .and_then(|val| val.parse::<usize>().ok())
                    .unwrap_or(1);
                let val = decode_ods_cell(cell_node);
                let effective_repeat = if val.is_empty() {
                    col_repeat.min(MAX_ODS_REPEATED_COLS)
                } else {
                    col_repeat.min(1024)
                };
                for _ in 0..effective_repeat {
                    row_cells.push(val.clone());
                }
            }
            trim_trailing_empty_cells(&mut row_cells);
            let effective_row_repeat = if row_cells.is_empty() { 1 } else { row_repeat };
            for _ in 0..effective_row_repeat {
                rows.push(row_cells.clone());
            }
        }
        trim_trailing_empty_rows(&mut rows);
        sheets.push(Sheet { name, rows });
    }
    Ok(Workbook { sheets })
}

fn decode_ods_cell(cell_node: &XmlNode) -> CellValue {
    let val_type = cell_node.attr("value-type").unwrap_or("");
    match val_type {
        "float" | "currency" | "percentage" => {
            if let Some(num) = cell_node
                .attr("value")
                .and_then(|raw| raw.parse::<f64>().ok())
            {
                return CellValue::Number(num);
            }
        }
        "boolean" => {
            if let Some(raw) = cell_node.attr("boolean-value") {
                return CellValue::Bool(raw.eq_ignore_ascii_case("true") || raw == "1");
            }
        }
        _ => {}
    }
    let mut paragraphs = Vec::new();
    for child in cell_node.child_elements() {
        if child.local_name.eq_ignore_ascii_case("p") {
            paragraphs.push(child.text_content());
        }
    }
    let joined = paragraphs.join("\n");
    if joined.is_empty() {
        CellValue::Empty
    } else {
        CellValue::Text(joined)
    }
}

// ── DOCX 与 HTML 表格提取 ──

fn extract_docx_tables_from_reader<R: Read + Seek>(reader: R) -> Result<Workbook, String> {
    let mut archive =
        ZipArchive::new(reader).map_err(|err| format!("无法作为 DOCX 包打开: {err}"))?;
    let doc_xml = read_zip_xml(&mut archive, "word/document.xml")?;
    let mut tbl_nodes = Vec::new();
    doc_xml.collect_descendants("tbl", &mut tbl_nodes);
    if tbl_nodes.is_empty() {
        return Err("DOCX 文档中未检测到任何表格".to_string());
    }
    let mut sheets = Vec::with_capacity(tbl_nodes.len());
    for (idx, tbl_node) in tbl_nodes.into_iter().enumerate() {
        let rows = parse_word_table(tbl_node);
        if !rows.is_empty() {
            sheets.push(Sheet {
                name: format!("Table{}", idx + 1),
                rows,
            });
        }
    }
    Ok(Workbook { sheets })
}

pub(crate) fn parse_word_table(tbl_node: &XmlNode) -> Vec<Vec<CellValue>> {
    let mut rows = Vec::new();
    for tr_node in tbl_node.child_elements() {
        if !tr_node.local_name.eq_ignore_ascii_case("tr") {
            continue;
        }
        let mut row_cells = Vec::new();
        for tc_node in tr_node.child_elements() {
            if !tc_node.local_name.eq_ignore_ascii_case("tc") {
                continue;
            }
            let span = tc_node
                .child("tcPr")
                .and_then(|pr| pr.child("gridSpan"))
                .and_then(|gs| gs.attr("val"))
                .and_then(|val| val.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 64);

            let mut paras = Vec::new();
            for p_node in tc_node.child_elements() {
                if p_node.local_name.eq_ignore_ascii_case("p") {
                    let mut runs = Vec::new();
                    p_node.collect_descendants("t", &mut runs);
                    let mut line = String::new();
                    for run in runs {
                        line.push_str(&run.text_content());
                    }
                    if !line.trim().is_empty() {
                        paras.push(line);
                    }
                }
            }
            let text = paras.join("\n");
            row_cells.push(infer_text_cell(&text));
            for _ in 1..span {
                row_cells.push(CellValue::Empty);
            }
        }
        trim_trailing_empty_cells(&mut row_cells);
        rows.push(row_cells);
    }
    trim_trailing_empty_rows(&mut rows);
    rows
}

fn extract_html_tables(html: &str) -> Result<Workbook, String> {
    // 顺序扫描所有 <table>...</table> 片段，兼容非严格 XHTML 页面
    let lower = html.to_ascii_lowercase();
    let mut sheets = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel_start) = lower[search_from..].find("<table") {
        let abs_start = search_from + rel_start;
        let Some(rel_end) = lower[abs_start..].find("</table>") else {
            break;
        };
        let abs_end = abs_start + rel_end + 8;
        let table_slice = &html[abs_start..abs_end];
        let rows = parse_single_html_table(table_slice);
        if !rows.is_empty() {
            sheets.push(Sheet {
                name: format!("Table{}", sheets.len() + 1),
                rows,
            });
        }
        search_from = abs_end;
    }
    if sheets.is_empty() {
        return Err("HTML 文档中未检测到任何 <table> 表格".to_string());
    }
    Ok(Workbook { sheets })
}

fn parse_single_html_table(table_html: &str) -> Vec<Vec<CellValue>> {
    let lower = table_html.to_ascii_lowercase();
    let mut rows = Vec::new();
    let mut pos = 0usize;
    while let Some(tr_rel) = lower[pos..].find("<tr") {
        let tr_start = pos + tr_rel;
        let Some(tr_gt) = lower[tr_start..].find('>') else {
            break;
        };
        let body_start = tr_start + tr_gt + 1;
        let tr_end = lower[body_start..]
            .find("</tr>")
            .map_or(table_html.len(), |off| body_start + off);
        let row_slice = &table_html[body_start..tr_end];
        let row_lower = &lower[body_start..tr_end];

        let mut cells = Vec::new();
        let mut cell_pos = 0usize;
        while cell_pos < row_lower.len() {
            let next_td = row_lower[cell_pos..].find("<td");
            let next_th = row_lower[cell_pos..].find("<th");
            let rel_cell = match (next_td, next_th) {
                (Some(td), Some(th)) => Some(td.min(th)),
                (Some(td), None) => Some(td),
                (None, Some(th)) => Some(th),
                (None, None) => None,
            };
            let Some(cell_off) = rel_cell else {
                break;
            };
            let open_start = cell_pos + cell_off;
            let Some(open_gt) = row_lower[open_start..].find('>') else {
                break;
            };
            let inner_start = open_start + open_gt + 1;
            let end_td = row_lower[inner_start..].find("</td>");
            let end_th = row_lower[inner_start..].find("</th>");
            let inner_end = match (end_td, end_th) {
                (Some(td), Some(th)) => inner_start + td.min(th),
                (Some(td), None) => inner_start + td,
                (None, Some(th)) => inner_start + th,
                (None, None) => row_slice.len(),
            };
            let raw_cell = strip_html_tags(&row_slice[inner_start..inner_end]);
            cells.push(infer_text_cell(raw_cell.trim()));
            cell_pos = (inner_end + 5).min(row_lower.len());
        }
        trim_trailing_empty_cells(&mut cells);
        if !cells.is_empty() {
            rows.push(cells);
        }
        pos = (tr_end + 5).min(table_html.len());
    }
    rows
}

fn strip_html_tags(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut inside_tag = false;
    let mut tag_buf = String::new();
    for ch in fragment.chars() {
        if ch == '<' {
            inside_tag = true;
            tag_buf.clear();
        } else if ch == '>' && inside_tag {
            inside_tag = false;
            let tag_lower = tag_buf.trim().to_ascii_lowercase();
            if tag_lower.starts_with("br") || tag_lower == "/p" || tag_lower == "/div" {
                out.push('\n');
            }
        } else if inside_tag {
            tag_buf.push(ch);
        } else {
            out.push(ch);
        }
    }
    super::xml_lite::unescape_xml(&out)
}

// ── CSV / TSV / JSON / Markdown 解析 ──

fn parse_delimited(text: &str, delimiter: char) -> Vec<Vec<CellValue>> {
    let mut rows: Vec<Vec<CellValue>> = Vec::new();
    let mut current_row: Vec<CellValue> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    current_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current_field.push(ch);
            }
        } else if ch == '"' && current_field.is_empty() {
            in_quotes = true;
        } else if ch == delimiter {
            current_row.push(infer_text_cell(&current_field));
            current_field.clear();
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            current_row.push(infer_text_cell(&current_field));
            current_field.clear();
            trim_trailing_empty_cells(&mut current_row);
            rows.push(std::mem::take(&mut current_row));
        } else if ch == '\n' {
            current_row.push(infer_text_cell(&current_field));
            current_field.clear();
            trim_trailing_empty_cells(&mut current_row);
            rows.push(std::mem::take(&mut current_row));
        } else {
            current_field.push(ch);
        }
    }
    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(infer_text_cell(&current_field));
        trim_trailing_empty_cells(&mut current_row);
        rows.push(current_row);
    }
    trim_trailing_empty_rows(&mut rows);
    rows
}

fn infer_text_cell(raw: &str) -> CellValue {
    if raw.is_empty() {
        return CellValue::Empty;
    }
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        return CellValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return CellValue::Bool(false);
    }
    // 保留带前导零的字符串（如编号 "00123"、邮编、代码），防止被吞成 123
    let stripped_sign = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let has_leading_zero = stripped_sign.len() > 1
        && stripped_sign.starts_with('0')
        && !stripped_sign.starts_with("0.")
        && !stripped_sign.starts_with("0e")
        && !stripped_sign.starts_with("0E");
    if !has_leading_zero
        && trimmed.len() <= 15
        && let Ok(num) = trimmed.parse::<f64>()
        && num.is_finite()
    {
        return CellValue::Number(num);
    }
    CellValue::Text(raw.to_string())
}

fn parse_markdown_tables(markdown: &str) -> Result<Workbook, String> {
    let mut sheets = Vec::new();
    let mut current_rows: Vec<Vec<CellValue>> = Vec::new();

    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 2 {
            let inner = &trimmed[1..trimmed.len() - 1];
            let parts: Vec<&str> = inner.split('|').collect();
            // 跳过 GFM 对齐分隔行 `| --- | :---: |`
            let is_separator = parts.iter().all(|part| {
                let clean = part.trim();
                !clean.is_empty()
                    && clean.chars().all(|ch| ch == '-' || ch == ':')
                    && clean.contains('-')
            });
            if is_separator {
                continue;
            }
            let cells: Vec<CellValue> = parts
                .into_iter()
                .map(|part| infer_text_cell(part.trim()))
                .collect();
            current_rows.push(cells);
        } else if !current_rows.is_empty() {
            sheets.push(Sheet {
                name: format!("Table{}", sheets.len() + 1),
                rows: std::mem::take(&mut current_rows),
            });
        }
    }
    if !current_rows.is_empty() {
        sheets.push(Sheet {
            name: format!("Table{}", sheets.len() + 1),
            rows: current_rows,
        });
    }
    if sheets.is_empty() {
        return Err("Markdown 文档中未找到 |...| 表格".to_string());
    }
    Ok(Workbook { sheets })
}

// ── 轻量 JSON 表格解析（支持对象数组 `[{...}]` 与二维数组 `[[...]]`） ──

#[derive(Debug, Clone)]
enum LiteJson {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<LiteJson>),
    Obj(Vec<(String, LiteJson)>),
}

fn parse_json_workbook(json_text: &str, default_name: &str) -> Result<Workbook, String> {
    let parsed = parse_lite_json(json_text)?;
    match parsed {
        LiteJson::Arr(items) => {
            let rows = json_array_to_rows(&items)?;
            Ok(Workbook {
                sheets: vec![Sheet {
                    name: default_name.to_string(),
                    rows,
                }],
            })
        }
        LiteJson::Obj(entries) => {
            // 若顶层对象每个字段都是数组，则一个字段对应一张工作表
            let mut sheets = Vec::new();
            for (key, val) in &entries {
                if let LiteJson::Arr(items) = val
                    && let Ok(rows) = json_array_to_rows(items)
                {
                    sheets.push(Sheet {
                        name: sanitize_sheet_title(key),
                        rows,
                    });
                }
            }
            if !sheets.is_empty() {
                return Ok(Workbook { sheets });
            }
            // 否则把单对象当作单行键值表
            let headers: Vec<CellValue> = entries
                .iter()
                .map(|(key, _)| CellValue::Text(key.clone()))
                .collect();
            let values: Vec<CellValue> = entries
                .iter()
                .map(|(_, val)| lite_json_to_cell(val))
                .collect();
            Ok(Workbook {
                sheets: vec![Sheet {
                    name: default_name.to_string(),
                    rows: vec![headers, values],
                }],
            })
        }
        _ => Err("JSON 顶层需为对象数组 [{...}]、二维数组 [[...]] 或多表对象".to_string()),
    }
}

fn json_array_to_rows(items: &[LiteJson]) -> Result<Vec<Vec<CellValue>>, String> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    if items.iter().all(|item| matches!(item, LiteJson::Obj(_))) {
        let mut columns: Vec<String> = Vec::new();
        for item in items {
            if let LiteJson::Obj(fields) = item {
                for (key, _) in fields {
                    if !columns.contains(key) {
                        columns.push(key.clone());
                    }
                }
            }
        }
        let mut rows = Vec::with_capacity(items.len() + 1);
        rows.push(columns.iter().cloned().map(CellValue::Text).collect());
        for item in items {
            if let LiteJson::Obj(fields) = item {
                let mut row = vec![CellValue::Empty; columns.len()];
                for (key, val) in fields {
                    if let Some(col_pos) = columns.iter().position(|col| col == key) {
                        row[col_pos] = lite_json_to_cell(val);
                    }
                }
                rows.push(row);
            }
        }
        return Ok(rows);
    }
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        match item {
            LiteJson::Arr(row_items) => {
                rows.push(row_items.iter().map(lite_json_to_cell).collect());
            }
            other => {
                rows.push(vec![lite_json_to_cell(other)]);
            }
        }
    }
    Ok(rows)
}

fn lite_json_to_cell(val: &LiteJson) -> CellValue {
    match val {
        LiteJson::Null => CellValue::Empty,
        LiteJson::Bool(flag) => CellValue::Bool(*flag),
        LiteJson::Num(num) => CellValue::Number(*num),
        LiteJson::Str(text) => CellValue::Text(text.clone()),
        LiteJson::Arr(_) | LiteJson::Obj(_) => CellValue::Text(encode_lite_json(val)),
    }
}

fn parse_lite_json(source: &str) -> Result<LiteJson, String> {
    let trimmed = source.trim_start_matches('\u{feff}').trim();
    let mut parser = JsonScanner {
        bytes: trimmed.as_bytes(),
        source: trimmed,
        pos: 0,
    };
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("JSON 尾部存在多余字符".to_string());
    }
    Ok(val)
}

struct JsonScanner<'a> {
    bytes: &'a [u8],
    source: &'a str,
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<LiteJson, String> {
        if depth > 128 {
            return Err("JSON 嵌套过深".to_string());
        }
        self.skip_ws();
        let Some(&ch) = self.bytes.get(self.pos) else {
            return Err("JSON 意外结束".to_string());
        };
        match ch {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(LiteJson::Str),
            b't' => {
                self.expect_literal(b"true")?;
                Ok(LiteJson::Bool(true))
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(LiteJson::Bool(false))
            }
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(LiteJson::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_number().map(LiteJson::Num),
            _ => Err(format!("非法 JSON 字符: {}", char::from(ch))),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err("非法 JSON 字面量".to_string())
        }
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'
            )
        {
            self.pos += 1;
        }
        let slice = &self.source[start..self.pos];
        slice
            .parse::<f64>()
            .ok()
            .filter(|num| num.is_finite())
            .ok_or_else(|| format!("非法 JSON 数字: {slice}"))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // 跳过首引号
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let rest = &self.source[self.pos..];
            let mut chars = rest.char_indices();
            let Some((_, ch)) = chars.next() else {
                break;
            };
            self.pos += ch.len_utf8();
            if ch == '"' {
                return Ok(out);
            }
            if ch == '\\' {
                let Some(&esc) = self.bytes.get(self.pos) else {
                    return Err("JSON 转义序列未完成".to_string());
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = self
                            .source
                            .get(self.pos..self.pos + 4)
                            .ok_or_else(|| "JSON \\uXXXX 长度不足".to_string())?;
                        let code = u16::from_str_radix(hex, 16)
                            .map_err(|_| "非法 JSON \\uXXXX 十六进制".to_string())?;
                        self.pos += 4;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                            && let Some(low_hex) = self.source.get(self.pos + 2..self.pos + 6)
                            && let Ok(low) = u16::from_str_radix(low_hex, 16)
                            && (0xDC00..=0xDFFF).contains(&low)
                        {
                            self.pos += 6;
                            let combined =
                                0x10000 + ((u32::from(code - 0xD800)) << 10) + u32::from(low - 0xDC00);
                            if let Some(decoded_ch) = char::from_u32(combined) {
                                out.push(decoded_ch);
                                continue;
                            }
                        }
                        if let Some(decoded_ch) = char::from_u32(u32::from(code)) {
                            out.push(decoded_ch);
                        }
                    }
                    _ => return Err("未知 JSON 转义字符".to_string()),
                }
            } else {
                out.push(ch);
            }
        }
        Err("JSON 字符串未闭合".to_string())
    }

    fn parse_array(&mut self, depth: usize) -> Result<LiteJson, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(LiteJson::Arr(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(LiteJson::Arr(items));
                }
                _ => return Err("JSON 数组缺少逗号或 ]".to_string()),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<LiteJson, String> {
        self.pos += 1;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(LiteJson::Obj(fields));
        }
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err("JSON 对象键须为双引号字符串".to_string());
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("JSON 对象键值间缺少冒号".to_string());
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(LiteJson::Obj(fields));
                }
                _ => return Err("JSON 对象缺少逗号或 }".to_string()),
            }
        }
    }
}

fn encode_lite_json(val: &LiteJson) -> String {
    let mut out = String::new();
    write_lite_json(val, &mut out);
    out
}

fn write_lite_json(val: &LiteJson, out: &mut String) {
    match val {
        LiteJson::Null => out.push_str("null"),
        LiteJson::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        LiteJson::Num(num) => out.push_str(&format_number(*num)),
        LiteJson::Str(text) => write_json_escaped_str(text, out),
        LiteJson::Arr(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_lite_json(item, out);
            }
            out.push(']');
        }
        LiteJson::Obj(fields) => {
            out.push('{');
            for (idx, (key, item)) in fields.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_json_escaped_str(key, out);
                out.push(':');
                write_lite_json(item, out);
            }
            out.push('}');
        }
    }
}

fn write_json_escaped_str(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ctrl if (ctrl as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ctrl as u32));
            }
            normal => out.push(normal),
        }
    }
    out.push('"');
}

// ── 各目标格式写出 ──

pub(crate) fn write_workbook(
    workbook: &Workbook,
    dest_path: &Path,
    output_ext: &str,
    options: &SheetOptions,
) -> Result<(), String> {
    match output_ext {
        "xlsx" => write_xlsx(workbook, dest_path),
        "ods" => write_ods(workbook, dest_path),
        "csv" => {
            let text = encode_delimited(&workbook.sheets[0], ',');
            let mut bytes = Vec::with_capacity(text.len() + 3);
            if !options.no_bom {
                bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            bytes.extend_from_slice(text.as_bytes());
            std::fs::write(dest_path, bytes).map_err(|err| format!("写入 CSV 失败: {err}"))
        }
        "tsv" => {
            let text = encode_delimited(&workbook.sheets[0], '\t');
            std::fs::write(dest_path, text.as_bytes())
                .map_err(|err| format!("写入 TSV 失败: {err}"))
        }
        "json" => {
            let text = encode_workbook_json(workbook, options.json_array);
            std::fs::write(dest_path, text.as_bytes())
                .map_err(|err| format!("写入 JSON 失败: {err}"))
        }
        "md" => {
            let text = encode_workbook_markdown(workbook);
            std::fs::write(dest_path, text.as_bytes())
                .map_err(|err| format!("写入 Markdown 失败: {err}"))
        }
        "html" => {
            let text = encode_workbook_html(workbook);
            std::fs::write(dest_path, text.as_bytes())
                .map_err(|err| format!("写入 HTML 失败: {err}"))
        }
        _ => Err(format!("不支持的输出扩展名: .{output_ext}")),
    }
}

fn write_xlsx(workbook: &Workbook, dest_path: &Path) -> Result<(), String> {
    let file = File::create(dest_path).map_err(|err| format!("创建 XLSX 文件失败: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut shared_map: HashMap<String, usize> = HashMap::new();
    let mut shared_list: Vec<String> = Vec::new();
    let mut sheet_xmls: Vec<String> = Vec::with_capacity(workbook.sheets.len());

    for sheet in &workbook.sheets {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        );
        for (row_idx, row) in sheet.rows.iter().enumerate() {
            let row_num = row_idx + 1;
            xml.push_str(&format!(r#"<row r="{row_num}">"#));
            for (col_idx, cell) in row.iter().enumerate() {
                if cell.is_empty() {
                    continue;
                }
                let cell_ref = format!("{}{row_num}", column_index_to_a1(col_idx));
                match cell {
                    CellValue::Empty => {}
                    CellValue::Number(num) if num.is_finite() => {
                        xml.push_str(&format!(
                            r#"<c r="{cell_ref}"><v>{}</v></c>"#,
                            format_number(*num)
                        ));
                    }
                    CellValue::Number(num) => {
                        let s_idx = intern_shared(&num.to_string(), &mut shared_map, &mut shared_list);
                        xml.push_str(&format!(r#"<c r="{cell_ref}" t="s"><v>{s_idx}</v></c>"#));
                    }
                    CellValue::Bool(flag) => {
                        let bit = if *flag { 1 } else { 0 };
                        xml.push_str(&format!(r#"<c r="{cell_ref}" t="b"><v>{bit}</v></c>"#));
                    }
                    CellValue::Text(text) => {
                        let s_idx = intern_shared(text, &mut shared_map, &mut shared_list);
                        xml.push_str(&format!(r#"<c r="{cell_ref}" t="s"><v>{s_idx}</v></c>"#));
                    }
                }
            }
            xml.push_str("</row>");
        }
        xml.push_str("</sheetData></worksheet>");
        sheet_xmls.push(xml);
    }

    // 1. [Content_Types].xml
    let mut ct = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>"#,
    );
    for idx in 0..workbook.sheets.len() {
        ct.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#,
            idx + 1
        ));
    }
    ct.push_str("</Types>");
    write_zip_text(&mut zip, "[Content_Types].xml", &ct, opts)?;

    // 2. _rels/.rels
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    write_zip_text(&mut zip, "_rels/.rels", root_rels, opts)?;

    // 3. xl/workbook.xml 与 xl/_rels/workbook.xml.rels
    let mut wb = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    let mut wb_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    let mut used_titles: Vec<String> = Vec::new();
    for (idx, sheet) in workbook.sheets.iter().enumerate() {
        let sheet_num = idx + 1;
        let title = unique_sheet_title(&sheet.name, &mut used_titles);
        wb.push_str(&format!(
            r#"<sheet name="{}" sheetId="{sheet_num}" r:id="rId{sheet_num}"/>"#,
            escape_xml(&title)
        ));
        wb_rels.push_str(&format!(
            r#"<Relationship Id="rId{sheet_num}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{sheet_num}.xml"/>"#
        ));
    }
    let styles_rid = workbook.sheets.len() + 1;
    let shared_rid = workbook.sheets.len() + 2;
    wb_rels.push_str(&format!(
        r#"<Relationship Id="rId{styles_rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#
    ));
    wb_rels.push_str(&format!(
        r#"<Relationship Id="rId{shared_rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>"#
    ));
    wb.push_str("</sheets></workbook>");
    wb_rels.push_str("</Relationships>");
    write_zip_text(&mut zip, "xl/workbook.xml", &wb, opts)?;
    write_zip_text(&mut zip, "xl/_rels/workbook.xml.rels", &wb_rels, opts)?;

    // 4. xl/styles.xml
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
  <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
  <borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;
    write_zip_text(&mut zip, "xl/styles.xml", styles, opts)?;

    // 5. xl/sharedStrings.xml
    let mut sst = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{0}" uniqueCount="{0}">"#,
        shared_list.len()
    );
    for item in &shared_list {
        sst.push_str(&format!(
            r#"<si><t xml:space="preserve">{}</t></si>"#,
            escape_xml(item)
        ));
    }
    sst.push_str("</sst>");
    write_zip_text(&mut zip, "xl/sharedStrings.xml", &sst, opts)?;

    // 6. xl/worksheets/sheetN.xml
    for (idx, sheet_xml) in sheet_xmls.iter().enumerate() {
        let entry = format!("xl/worksheets/sheet{}.xml", idx + 1);
        write_zip_text(&mut zip, &entry, sheet_xml, opts)?;
    }

    zip.finish()
        .map_err(|err| format!("完成 XLSX 写入失败: {err}"))?;
    Ok(())
}

fn write_ods(workbook: &Workbook, dest_path: &Path) -> Result<(), String> {
    let file = File::create(dest_path).map_err(|err| format!("创建 ODS 文件失败: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    // ODF 规范要求首个条目 mimetype 无压缩存储
    write_zip_text(
        &mut zip,
        "mimetype",
        "application/vnd.oasis.opendocument.spreadsheet",
        stored,
    )?;

    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#;
    write_zip_text(&mut zip, "META-INF/manifest.xml", manifest, deflated)?;

    let mut content = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:spreadsheet>"#,
    );
    let mut used_titles: Vec<String> = Vec::new();
    for sheet in &workbook.sheets {
        let title = unique_sheet_title(&sheet.name, &mut used_titles);
        content.push_str(&format!(r#"<table:table table:name="{}">"#, escape_xml(&title)));
        for row in &sheet.rows {
            content.push_str("<table:table-row>");
            for cell in row {
                match cell {
                    CellValue::Empty => content.push_str("<table:table-cell/>"),
                    CellValue::Number(num) if num.is_finite() => {
                        let text = format_number(*num);
                        content.push_str(&format!(
                            r#"<table:table-cell office:value-type="float" office:value="{text}"><text:p>{text}</text:p></table:table-cell>"#
                        ));
                    }
                    CellValue::Bool(flag) => {
                        let val_str = if *flag { "true" } else { "false" };
                        let disp = if *flag { "TRUE" } else { "FALSE" };
                        content.push_str(&format!(
                            r#"<table:table-cell office:value-type="boolean" office:boolean-value="{val_str}"><text:p>{disp}</text:p></table:table-cell>"#
                        ));
                    }
                    other => {
                        let text = other.display_text();
                        content.push_str("<table:table-cell office:value-type=\"string\">");
                        for line in text.split('\n') {
                            content.push_str(&format!("<text:p>{}</text:p>", escape_xml(line)));
                        }
                        content.push_str("</table:table-cell>");
                    }
                }
            }
            content.push_str("</table:table-row>");
        }
        content.push_str("</table:table>");
    }
    content.push_str("</office:spreadsheet></office:body></office:document-content>");
    write_zip_text(&mut zip, "content.xml", &content, deflated)?;
    zip.finish()
        .map_err(|err| format!("完成 ODS 写入失败: {err}"))?;
    Ok(())
}

fn write_zip_text<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    content: &str,
    opts: SimpleFileOptions,
) -> Result<(), String> {
    zip.start_file(name, opts)
        .map_err(|err| format!("写入包条目 {name} 失败: {err}"))?;
    zip.write_all(content.as_bytes())
        .map_err(|err| format!("写入包条目 {name} 内容失败: {err}"))
}

fn intern_shared(
    text: &str,
    shared_map: &mut HashMap<String, usize>,
    shared_list: &mut Vec<String>,
) -> usize {
    if let Some(&existing) = shared_map.get(text) {
        return existing;
    }
    let next_idx = shared_list.len();
    shared_list.push(text.to_string());
    shared_map.insert(text.to_string(), next_idx);
    next_idx
}

fn unique_sheet_title(desired: &str, used: &mut Vec<String>) -> String {
    let base = sanitize_sheet_title(desired);
    if !used.iter().any(|existing| existing.eq_ignore_ascii_case(&base)) {
        used.push(base.clone());
        return base;
    }
    for suffix in 2..1000 {
        let suffix_text = format!("_{suffix}");
        let keep_chars = 31usize.saturating_sub(suffix_text.len());
        let prefix: String = base.chars().take(keep_chars).collect();
        let candidate = format!("{prefix}{suffix_text}");
        if !used
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&candidate))
        {
            used.push(candidate.clone());
            return candidate;
        }
    }
    base
}

fn encode_delimited(sheet: &Sheet, delimiter: char) -> String {
    let mut out = String::new();
    for row in &sheet.rows {
        for (col_idx, cell) in row.iter().enumerate() {
            if col_idx > 0 {
                out.push(delimiter);
            }
            let text = cell.display_text();
            let needs_quote = text.contains(delimiter)
                || text.contains('"')
                || text.contains('\n')
                || text.contains('\r');
            if needs_quote {
                out.push('"');
                for ch in text.chars() {
                    if ch == '"' {
                        out.push('"');
                    }
                    out.push(ch);
                }
                out.push('"');
            } else {
                out.push_str(&text);
            }
        }
        out.push('\n');
    }
    out
}

fn encode_workbook_json(workbook: &Workbook, force_array: bool) -> String {
    if workbook.sheets.len() == 1 {
        encode_lite_json(&sheet_to_lite_json(&workbook.sheets[0], force_array))
    } else {
        let fields = workbook
            .sheets
            .iter()
            .map(|sheet| (sheet.name.clone(), sheet_to_lite_json(sheet, force_array)))
            .collect();
        encode_lite_json(&LiteJson::Obj(fields))
    }
}

fn sheet_to_lite_json(sheet: &Sheet, force_array: bool) -> LiteJson {
    if sheet.rows.is_empty() {
        return LiteJson::Arr(Vec::new());
    }
    let header_row = &sheet.rows[0];
    let can_use_headers = !force_array
        && sheet.rows.len() >= 2
        && !header_row.is_empty()
        && header_row.iter().any(|cell| !cell.is_empty());

    if can_use_headers {
        let headers: Vec<String> = header_row
            .iter()
            .enumerate()
            .map(|(idx, cell)| {
                let name = cell.display_text();
                if name.trim().is_empty() {
                    format!("column_{}", idx + 1)
                } else {
                    name
                }
            })
            .collect();
        let mut records = Vec::with_capacity(sheet.rows.len() - 1);
        for row in &sheet.rows[1..] {
            let mut fields = Vec::with_capacity(headers.len());
            for (col_idx, key) in headers.iter().enumerate() {
                let val = row
                    .get(col_idx)
                    .map_or(LiteJson::Null, cell_to_lite_json);
                fields.push((key.clone(), val));
            }
            records.push(LiteJson::Obj(fields));
        }
        LiteJson::Arr(records)
    } else {
        LiteJson::Arr(
            sheet
                .rows
                .iter()
                .map(|row| LiteJson::Arr(row.iter().map(cell_to_lite_json).collect()))
                .collect(),
        )
    }
}

fn cell_to_lite_json(cell: &CellValue) -> LiteJson {
    match cell {
        CellValue::Empty => LiteJson::Null,
        CellValue::Text(text) => LiteJson::Str(text.clone()),
        CellValue::Number(num) => LiteJson::Num(*num),
        CellValue::Bool(flag) => LiteJson::Bool(*flag),
    }
}

pub(crate) fn encode_workbook_markdown(workbook: &Workbook) -> String {
    let mut out = String::new();
    let multi = workbook.sheets.len() > 1;
    for (sheet_idx, sheet) in workbook.sheets.iter().enumerate() {
        if sheet_idx > 0 {
            out.push('\n');
        }
        if multi {
            out.push_str(&format!("## {}\n\n", sheet.name));
        }
        out.push_str(&sheet_to_markdown(sheet));
    }
    out
}

pub(crate) fn sheet_to_markdown(sheet: &Sheet) -> String {
    let col_count = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (row_idx, row) in sheet.rows.iter().enumerate() {
        out.push('|');
        for col_idx in 0..col_count {
            let text = row
                .get(col_idx)
                .map(CellValue::display_text)
                .unwrap_or_default()
                .replace('|', "\\|")
                .replace('\r', "")
                .replace('\n', "<br>");
            out.push(' ');
            out.push_str(&text);
            out.push_str(" |");
        }
        out.push('\n');
        if row_idx == 0 {
            out.push('|');
            for _ in 0..col_count {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out
}

pub(crate) fn encode_workbook_html(workbook: &Workbook) -> String {
    let mut body = String::from(
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="UTF-8">
<title>表格导出</title>
<style>
  body { font-family: system-ui, -apple-system, sans-serif; margin: 24px; color: #1e293b; }
  h2 { font-size: 16px; margin: 20px 0 8px; }
  table { border-collapse: collapse; width: 100%; margin-bottom: 24px; font-size: 13px; }
  th, td { border: 1px solid #cbd5e1; padding: 6px 10px; text-align: left; vertical-align: top; white-space: pre-wrap; }
  th { background: #f8fafc; font-weight: 600; }
</style>
</head>
<body>
"#,
    );
    for sheet in &workbook.sheets {
        if workbook.sheets.len() > 1 {
            body.push_str(&format!("<h2>{}</h2>\n", escape_xml(&sheet.name)));
        }
        body.push_str("<table>\n");
        for (row_idx, row) in sheet.rows.iter().enumerate() {
            let cell_tag = if row_idx == 0 { "th" } else { "td" };
            body.push_str("  <tr>");
            for cell in row {
                body.push_str(&format!(
                    "<{cell_tag}>{}</{cell_tag}>",
                    escape_xml(&cell.display_text())
                ));
            }
            body.push_str("</tr>\n");
        }
        body.push_str("</table>\n");
    }
    body.push_str("</body>\n</html>\n");
    body
}

fn format_number(num: f64) -> String {
    if !num.is_finite() {
        return "0".to_string();
    }
    if num.fract() == 0.0 && num.abs() < 1e16 {
        format!("{}", num as i64)
    } else {
        format!("{num}")
    }
}

fn trim_trailing_empty_cells(cells: &mut Vec<CellValue>) {
    while cells.last().is_some_and(CellValue::is_empty) {
        cells.pop();
    }
}

fn trim_trailing_empty_rows(rows: &mut Vec<Vec<CellValue>>) {
    while rows.last().is_some_and(Vec::is_empty) {
        rows.pop();
    }
}

#[allow(dead_code)]
fn _keep_read_zip_entry_bytes_used() {
    let _ = read_zip_entry_bytes::<Cursor<Vec<u8>>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_csv_xlsx_ods_json_and_md() {
        let dir = std::env::temp_dir().join(format!("zpack-sheet-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let csv_path = dir.join("orders.csv");
        let xlsx_path = dir.join("orders.xlsx");
        let ods_path = dir.join("orders.ods");
        let json_path = dir.join("orders.json");
        let md_path = dir.join("orders.md");
        let round_xlsx = dir.join("from_json.xlsx");

        std::fs::write(
            &csv_path,
            "code,item,qty,active\n00123,Keyboard,2,true\n00456,\"Mouse, Pro\",5,false\n",
        )
        .expect("write csv");

        let opts = SheetOptions::default();
        let r1 = convert_sheet(
            &csv_path.to_string_lossy(),
            &xlsx_path.to_string_lossy(),
            &opts,
        )
        .expect("csv -> xlsx");
        assert_eq!(r1.row_count, 3);

        let r2 = convert_sheet(
            &xlsx_path.to_string_lossy(),
            &ods_path.to_string_lossy(),
            &opts,
        )
        .expect("xlsx -> ods");
        assert_eq!(r2.row_count, 3);

        let r3 = convert_sheet(
            &ods_path.to_string_lossy(),
            &json_path.to_string_lossy(),
            &opts,
        )
        .expect("ods -> json");
        assert_eq!(r3.row_count, 3);

        let json_text = std::fs::read_to_string(&json_path).expect("read json");
        // 前导零 "00123" 必须完整保留为字符串而非 123
        assert!(json_text.contains("\"00123\""), "{json_text}");
        assert!(json_text.contains("\"Mouse, Pro\""), "{json_text}");

        convert_sheet(
            &json_path.to_string_lossy(),
            &md_path.to_string_lossy(),
            &opts,
        )
        .expect("json -> md");
        convert_sheet(
            &md_path.to_string_lossy(),
            &round_xlsx.to_string_lossy(),
            &opts,
        )
        .expect("md -> xlsx");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
