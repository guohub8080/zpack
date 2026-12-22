//! 批量文件重命名引擎（纯 Rust，零外部依赖）：
//! - 规则组合：查找替换（支持忽略大小写）、前缀 / 后缀、自动递增序号（起始值 / 步长 / 零填充位宽 / 分隔符）、
//!   文件修改日期、照片 EXIF 拍摄日期（纯 Rust 读 JPEG APP1 `DateTimeOriginal` `0x9003` / `DateTime` `0x0132`）、
//!   大小写转换（小写 / 大写 / 首字母大写）、扩展名修改。
//! - 安全保障：严格冲突预检（目标重名 / 覆盖未选中已有文件拒绝执行）、两阶段临时名改名彻底杜绝
//!   `a→b, b→a` 或 `1→2, 2→3` 链式自碰撞、`--dry-run` 实时预览、自动输出可回滚条目清单支持 `--undo` 一键撤销。

mod regex_lite;

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};

use crate::contract::json::Json;

/// 文件名大小写变换模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaseMode {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

impl CaseMode {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "keep" | "none" => Some(Self::Keep),
            "lower" => Some(Self::Lower),
            "upper" => Some(Self::Upper),
            "title" => Some(Self::Title),
            _ => None,
        }
    }
}

/// 日期标签插入位置
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DatePlacement {
    #[default]
    None,
    Prefix,
    Suffix,
}

impl DatePlacement {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Some(Self::None),
            "prefix" => Some(Self::Prefix),
            "suffix" => Some(Self::Suffix),
            _ => None,
        }
    }
}

/// 日期来源（文件修改时间 / 照片 EXIF 拍摄时间回落修改时间）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DateSource {
    #[default]
    Modified,
    Exif,
}

/// 序号位置
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NumberPlacement {
    #[default]
    None,
    Prefix,
    Suffix,
    Replace,
}

impl NumberPlacement {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Some(Self::None),
            "prefix" => Some(Self::Prefix),
            "suffix" => Some(Self::Suffix),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }
}

/// 批量重命名规则集
#[derive(Debug, Clone, Default)]
pub struct RenameRules {
    pub find: String,
    pub replace: String,
    pub use_regex: bool,
    pub ignore_case: bool,
    pub prefix: String,
    pub suffix: String,
    pub case_mode: CaseMode,
    /// 统一替换扩展名（如 `jpg` 或 `.jpg`；空 = 保持原扩展名）
    pub extension: String,
    pub number_placement: NumberPlacement,
    pub number_start: u64,
    pub number_step: u64,
    pub number_width: usize,
    pub number_sep: String,
    pub date_placement: DatePlacement,
    pub date_source: DateSource,
    /// 日期输出格式（空 = `YYYYMMDD`；支持 `YYYY-MM-DD` / `YYYY_MM_DD` / `YYYY.MM.DD` / `YYYYMMDD`）
    pub date_format: String,
    /// 自定义替换基名模板（当 `number_placement == Replace` 时作为前缀，如 `IMG_`）
    pub base_name: String,
}

/// 单条规划或执行记录
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameItem {
    pub from: String,
    pub to: String,
    pub changed: bool,
    pub conflict: Option<String>,
}

impl RenameItem {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("from", Json::str(self.from.clone())),
            ("to", Json::str(self.to.clone())),
            ("changed", Json::Bool(self.changed)),
        ];
        if let Some(reason) = &self.conflict {
            fields.push(("conflict", Json::str(reason.clone())));
        }
        Json::object(fields)
    }
}

/// 批量重命名结果报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameReport {
    pub dry_run: bool,
    pub total: usize,
    pub renamed_count: usize,
    pub unchanged_count: usize,
    pub conflict_count: usize,
    pub items: Vec<RenameItem>,
}

impl RenameReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("dry_run", Json::Bool(self.dry_run)),
            ("total", Json::Int(self.total as i64)),
            ("renamed_count", Json::Int(self.renamed_count as i64)),
            ("changed_count", Json::Int(self.renamed_count as i64)),
            ("unchanged_count", Json::Int(self.unchanged_count as i64)),
            ("conflict_count", Json::Int(self.conflict_count as i64)),
            (
                "items",
                Json::Array(self.items.iter().map(RenameItem::to_json).collect()),
            ),
        ])
    }
}

/// 计算全部重命名方案并做严格冲突预检（纯只读，不修改磁盘）
pub fn plan(paths: &[String], rules: &RenameRules) -> Result<RenameReport, String> {
    if paths.is_empty() {
        return Err("至少需要提供一个待重命名文件".to_string());
    }
    let compiled_regex = if rules.use_regex && !rules.find.is_empty() {
        Some(
            regex_lite::LiteRegex::compile(&rules.find, rules.ignore_case)
                .map_err(|err| format!("查找正则非法：{err}"))?,
        )
    } else {
        None
    };
    let step = rules.number_step.max(1);
    let width = rules.number_width.clamp(1, 10);
    let mut items: Vec<RenameItem> = Vec::with_capacity(paths.len());

    // 用规范化小写键在 Windows/macOS 等大小写不敏感文件系统上防撞名
    let source_keys: HashSet<String> = paths.iter().map(|p| path_collision_key(p)).collect();
    let mut target_counts: HashMap<String, usize> = HashMap::new();

    for (idx, raw_path) in paths.iter().enumerate() {
        let path = Path::new(raw_path);
        if !path.exists() {
            return Err(format!("路径不存在: {raw_path}"));
        }
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("文件名包含非法 UTF-8: {raw_path}"))?;
        let is_dir = path.is_dir();

        let (orig_stem, orig_ext) = if is_dir {
            (file_name.to_string(), String::new())
        } else {
            split_stem_ext(file_name)
        };

        let mut stem = orig_stem.clone();
        if !rules.find.is_empty() {
            if let Some(regex) = &compiled_regex {
                stem = regex.replace_all(&stem, &rules.replace)?;
            } else {
                stem = replace_text(&stem, &rules.find, &rules.replace, rules.ignore_case);
            }
        }

        if rules.date_placement != DatePlacement::None
            && let Some(date_tag) = resolve_date_tag(path, rules.date_source, &rules.date_format)
        {
            match rules.date_placement {
                DatePlacement::Prefix => stem = format!("{date_tag}_{stem}"),
                DatePlacement::Suffix => stem = format!("{stem}_{date_tag}"),
                DatePlacement::None => {}
            }
        }

        if rules.number_placement != NumberPlacement::None {
            let number_val = rules.number_start.saturating_add((idx as u64).saturating_mul(step));
            let formatted = format!("{number_val:0width$}");
            let sep = &rules.number_sep;
            match rules.number_placement {
                NumberPlacement::Prefix => stem = format!("{formatted}{sep}{stem}"),
                NumberPlacement::Suffix => stem = format!("{stem}{sep}{formatted}"),
                NumberPlacement::Replace => {
                    let base = rules.base_name.trim();
                    stem = if base.is_empty() {
                        formatted
                    } else {
                        format!("{base}{sep}{formatted}")
                    };
                }
                NumberPlacement::None => {}
            }
        }

        if !rules.prefix.is_empty() {
            stem = format!("{}{stem}", rules.prefix);
        }
        if !rules.suffix.is_empty() {
            stem = format!("{stem}{}", rules.suffix);
        }
        stem = apply_case(&stem, rules.case_mode);

        let final_ext = if is_dir || rules.extension.trim().is_empty() {
            orig_ext
        } else {
            let cleaned = rules.extension.trim().trim_start_matches('.');
            format!(".{cleaned}")
        };
        let new_name = format!("{stem}{final_ext}");
        if new_name.is_empty() || contains_invalid_filename_char(&new_name) {
            items.push(RenameItem {
                from: raw_path.clone(),
                to: parent.join(&new_name).to_string_lossy().into_owned(),
                changed: false,
                conflict: Some(format!("生成的新文件名非法: {new_name}")),
            });
            continue;
        }
        let target_path = parent.join(&new_name).to_string_lossy().into_owned();
        let changed = target_path != *raw_path;
        let target_key = path_collision_key(&target_path);
        *target_counts.entry(target_key).or_insert(0) += 1;

        items.push(RenameItem {
            from: raw_path.clone(),
            to: target_path,
            changed,
            conflict: None,
        });
    }

    let mut conflict_count = 0usize;
    let mut renamed_count = 0usize;
    let mut unchanged_count = 0usize;

    for item in &mut items {
        if item.conflict.is_some() {
            conflict_count += 1;
            continue;
        }
        let key = path_collision_key(&item.to);
        if target_counts.get(&key).copied().unwrap_or(0) > 1 {
            item.conflict = Some("多个文件重命名后目标名重复".to_string());
            conflict_count += 1;
            continue;
        }
        if item.changed && !source_keys.contains(&key) && Path::new(&item.to).exists() {
            item.conflict = Some("目标路径已存在同名文件".to_string());
            conflict_count += 1;
            continue;
        }
        if item.changed {
            renamed_count += 1;
        } else {
            unchanged_count += 1;
        }
    }

    Ok(RenameReport {
        dry_run: true,
        total: items.len(),
        renamed_count,
        unchanged_count,
        conflict_count,
        items,
    })
}

/// 执行批量重命名（两阶段临时名避免链式/互换自碰撞；存在任何冲突时拒绝动盘）
pub fn execute(
    paths: &[String],
    rules: &RenameRules,
    dry_run: bool,
) -> Result<RenameReport, String> {
    let mut report = plan(paths, rules)?;
    if dry_run {
        return Ok(report);
    }
    if report.conflict_count > 0 {
        return Err(format!(
            "检测到 {} 处文件名冲突，已中止重命名（请先调整规则）",
            report.conflict_count
        ));
    }
    let pairs: Vec<(String, String)> = report
        .items
        .iter()
        .filter(|item| item.changed)
        .map(|item| (item.from.clone(), item.to.clone()))
        .collect();
    apply_pairs_two_phase(&pairs)?;
    report.dry_run = false;
    Ok(report)
}

/// 按 pairs（每项 `from → to`）反向撤销批量重命名
pub fn undo_pairs(pairs: &[(String, String)]) -> Result<RenameReport, String> {
    if pairs.is_empty() {
        return Err("撤销列表为空".to_string());
    }
    let reversed: Vec<(String, String)> = pairs
        .iter()
        .map(|(from, to)| (to.clone(), from.clone()))
        .collect();
    for (src, _) in &reversed {
        if !Path::new(src).exists() {
            return Err(format!("无法撤销：找不到文件 {src}"));
        }
    }
    apply_pairs_two_phase(&reversed)?;
    let items: Vec<RenameItem> = reversed
        .into_iter()
        .map(|(from, to)| RenameItem {
            changed: from != to,
            from,
            to,
            conflict: None,
        })
        .collect();
    let count = items.len();
    Ok(RenameReport {
        dry_run: false,
        total: count,
        renamed_count: count,
        unchanged_count: 0,
        conflict_count: 0,
        items,
    })
}

/// 两阶段改名：先全部改为同目录唯一临时名，再落为最终目标名，遇错尽最大努力回滚
fn apply_pairs_two_phase(pairs: &[(String, String)]) -> Result<(), String> {
    if pairs.is_empty() {
        return Ok(());
    }
    let stamp: u32 = rand::RngExt::random(&mut rand::rng());
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(pairs.len());

    // 阶段 1：源 → 临时名
    for (idx, (from, to)) in pairs.iter().enumerate() {
        let from_path = PathBuf::from(from);
        let to_path = PathBuf::from(to);
        let parent = from_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let temp_path = parent.join(format!(".zpack-rename-{stamp}-{idx}.tmp"));
        if let Err(err) = std::fs::rename(&from_path, &temp_path) {
            for (orig, tmp, _) in staged.iter().rev() {
                let _ = std::fs::rename(tmp, orig);
            }
            return Err(format!("重命名失败（{from}）：{err}"));
        }
        staged.push((from_path, temp_path, to_path));
    }

    // 阶段 2：临时名 → 最终目标名
    let mut completed: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(staged.len());
    for (idx, (orig, tmp, dst)) in staged.iter().enumerate() {
        if let Err(err) = std::fs::rename(tmp, dst) {
            for (done_orig, done_dst) in completed.iter().rev() {
                let _ = std::fs::rename(done_dst, done_orig);
            }
            for (rem_orig, rem_tmp, _) in staged[idx..].iter().rev() {
                let _ = std::fs::rename(rem_tmp, rem_orig);
            }
            return Err(format!(
                "重命名落盘失败（{} → {}）：{err}",
                orig.display(),
                dst.display()
            ));
        }
        completed.push((orig.clone(), dst.clone()));
    }
    Ok(())
}

fn split_stem_ext(file_name: &str) -> (String, String) {
    match file_name.rfind('.') {
        Some(dot) if dot > 0 => (file_name[..dot].to_string(), file_name[dot..].to_string()),
        _ => (file_name.to_string(), String::new()),
    }
}

fn path_collision_key(path: &str) -> String {
    if cfg!(windows) || cfg!(target_os = "macos") {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

fn contains_invalid_filename_char(name: &str) -> bool {
    name.chars()
        .any(|ch| matches!(ch, '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

fn replace_text(text: &str, find: &str, replace: &str, ignore_case: bool) -> String {
    if !ignore_case {
        return text.replace(find, replace);
    }
    let lower_text = text.to_lowercase();
    let lower_find = find.to_lowercase();
    if lower_find.is_empty() {
        return text.to_string();
    }
    // 仅在字符字节长度对齐时做无损大小写不敏感替换（ASCII 常见场景精确匹配）
    if lower_text.len() != text.len() {
        return text.replace(find, replace);
    }
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(pos) = lower_text[cursor..].find(&lower_find) {
        result.push_str(&text[cursor..cursor + pos]);
        result.push_str(replace);
        cursor += pos + lower_find.len();
    }
    result.push_str(&text[cursor..]);
    result
}

fn apply_case(text: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Keep => text.to_string(),
        CaseMode::Lower => text.to_lowercase(),
        CaseMode::Upper => text.to_uppercase(),
        CaseMode::Title => {
            let mut out = String::with_capacity(text.len());
            let mut start_word = true;
            for ch in text.chars() {
                if ch.is_whitespace() || ch == '_' || ch == '-' {
                    out.push(ch);
                    start_word = true;
                } else if start_word {
                    for upper in ch.to_uppercase() {
                        out.push(upper);
                    }
                    start_word = false;
                } else {
                    for lower in ch.to_lowercase() {
                        out.push(lower);
                    }
                }
            }
            out
        }
    }
}

/// 获取日期标签：EXIF 模式优先读 JPEG EXIF 拍摄日期，无 EXIF 回落文件修改日期；按 `date_format` 排版
fn resolve_date_tag(path: &Path, source: DateSource, date_format: &str) -> Option<String> {
    let (year, month, day) = if source == DateSource::Exif
        && let Some(exif_ymd) = read_jpeg_exif_date_ymd(path)
    {
        exif_ymd
    } else {
        let modified = std::fs::metadata(path).ok()?.modified().ok()?;
        let local: DateTime<Local> = modified.into();
        (
            local.format("%Y").to_string(),
            local.format("%m").to_string(),
            local.format("%d").to_string(),
        )
    };
    Some(format_ymd(&year, &month, &day, date_format))
}

fn format_ymd(year: &str, month: &str, day: &str, spec: &str) -> String {
    match spec.trim().to_ascii_uppercase().as_str() {
        "" | "YYYYMMDD" | "%Y%M%D" => format!("{year}{month}{day}"),
        "YYYY-MM-DD" | "%Y-%M-%D" => format!("{year}-{month}-{day}"),
        "YYYY_MM_DD" | "%Y_%M_%D" => format!("{year}_{month}_{day}"),
        "YYYY.MM.DD" | "%Y.%M.%D" => format!("{year}.{month}.{day}"),
        _ => spec
            .replace("YYYY", year)
            .replace("MM", month)
            .replace("DD", day),
    }
}

/// 纯 Rust 轻量解析 JPEG APP1 EXIF 中的拍摄日期（`YYYY:MM:DD HH:MM:SS` → `(YYYY, MM, DD)`）
fn read_jpeg_exif_date_ymd(path: &Path) -> Option<(String, String, String)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut soi = [0u8; 2];
    file.read_exact(&mut soi).ok()?;
    if soi != [0xFF, 0xD8] {
        return None;
    }
    for _ in 0..32 {
        let mut header = [0u8; 2];
        file.read_exact(&mut header).ok()?;
        if header[0] != 0xFF {
            return None;
        }
        let marker = header[1];
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        let mut len_bytes = [0u8; 2];
        file.read_exact(&mut len_bytes).ok()?;
        let seg_len = usize::from(u16::from_be_bytes(len_bytes));
        if seg_len < 2 {
            return None;
        }
        let payload_len = seg_len - 2;
        if marker == 0xE1 && payload_len <= 131_072 {
            let mut payload = vec![0u8; payload_len];
            file.read_exact(&mut payload).ok()?;
            if payload.starts_with(b"Exif\0\0")
                && let Some(found) = scan_exif_ascii_date(&payload[6..])
            {
                return Some(found);
            }
        } else {
            file.seek(SeekFrom::Current(payload_len as i64)).ok()?;
        }
    }
    None
}

/// 在 EXIF 字节段内安全定位标准 `YYYY:MM:DD HH:MM:SS` 日期字符串（EXIF DateTimeOriginal / DateTime）
fn scan_exif_ascii_date(bytes: &[u8]) -> Option<(String, String, String)> {
    if bytes.len() < 19 {
        return None;
    }
    for window in bytes.windows(19) {
        let is_date = window[0..4].iter().all(u8::is_ascii_digit)
            && window[4] == b':'
            && window[5..7].iter().all(u8::is_ascii_digit)
            && window[7] == b':'
            && window[8..10].iter().all(u8::is_ascii_digit)
            && window[10] == b' '
            && window[11..13].iter().all(u8::is_ascii_digit)
            && window[13] == b':';
        if is_date {
            let year = std::str::from_utf8(&window[0..4]).ok()?;
            let month = std::str::from_utf8(&window[5..7]).ok()?;
            let day = std::str::from_utf8(&window[8..10]).ok()?;
            return Some((year.to_string(), month.to_string(), day.to_string()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_two_phase_and_undo_work_without_collision() {
        let dir = std::env::temp_dir().join(format!("zpack-rename-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");

        let f1 = dir.join("1.txt");
        let f2 = dir.join("2.txt");
        std::fs::write(&f1, "one").expect("写1");
        std::fs::write(&f2, "two").expect("写2");

        let inputs = vec![
            f1.to_string_lossy().into_owned(),
            f2.to_string_lossy().into_owned(),
        ];
        // 故意制造链式重命名：1.txt → 2.txt, 2.txt → 3.txt（单阶段会覆盖，两阶段必须安全成功）
        let rules = RenameRules {
            number_placement: NumberPlacement::Replace,
            number_start: 2,
            number_step: 1,
            number_width: 1,
            ..RenameRules::default()
        };

        let preview = execute(&inputs, &rules, true).expect("预览");
        assert_eq!(preview.conflict_count, 0);
        assert_eq!(preview.renamed_count, 2);

        let done = execute(&inputs, &rules, false).expect("执行");
        assert_eq!(done.renamed_count, 2);
        assert_eq!(std::fs::read_to_string(dir.join("2.txt")).expect("读2"), "one");
        assert_eq!(std::fs::read_to_string(dir.join("3.txt")).expect("读3"), "two");

        // 撤销回到原状
        let pairs: Vec<(String, String)> = done
            .items
            .iter()
            .map(|item| (item.from.clone(), item.to.clone()))
            .collect();
        undo_pairs(&pairs).expect("撤销");
        assert_eq!(std::fs::read_to_string(&f1).expect("读回1"), "one");
        assert_eq!(std::fs::read_to_string(&f2).expect("读回2"), "two");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_duplicate_target_conflict() {
        let dir = std::env::temp_dir().join(format!("zpack-rename-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "a").expect("a");
        std::fs::write(&b, "b").expect("b");
        let rules = RenameRules {
            find: "a".to_string(),
            replace: "b".to_string(),
            ..RenameRules::default()
        };
        let inputs = vec![a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()];
        let report = plan(&inputs, &rules).expect("预览");
        assert_eq!(report.conflict_count, 2);
        assert!(execute(&inputs, &rules, false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regex_capture_replace_and_date_format_work() {
        let dir = std::env::temp_dir().join(format!("zpack-rename-regex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let sample = dir.join("IMG_2025_001.jpg");
        std::fs::write(&sample, "img").expect("写样本");

        let rules = RenameRules {
            find: r"^IMG_(\d{4})_(\d+)$".to_string(),
            replace: "Photo-$2-$1".to_string(),
            use_regex: true,
            date_placement: DatePlacement::Prefix,
            date_format: "YYYY-MM-DD".to_string(),
            ..RenameRules::default()
        };
        let inputs = vec![sample.to_string_lossy().into_owned()];
        let report = plan(&inputs, &rules).expect("预览正则+日期");
        assert_eq!(report.conflict_count, 0);
        assert_eq!(report.renamed_count, 1);
        let target_name = Path::new(&report.items[0].to)
            .file_name()
            .and_then(|name| name.to_str())
            .expect("文件名");
        assert!(
            target_name.ends_with("_Photo-001-2025.jpg"),
            "正则反向引用替换结果不符: {target_name}"
        );
        // 前缀格式应为 YYYY-MM-DD_
        assert_eq!(&target_name[4..5], "-");
        assert_eq!(&target_name[7..8], "-");
        assert_eq!(&target_name[10..11], "_");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
