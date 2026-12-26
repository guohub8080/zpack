//! 电子书格式转换引擎：纯 Rust 零依赖实现 `TXT / Markdown / HTML ↔ EPUB` 双向互转，
//! 同时支持探测本机 Calibre (`ebook-convert`) 无缝扩展 `MOBI / AZW3 / FB2 / RTF` 互转。
//!
//! EPUB 本质上是标准 ZIP 容器（首个条目 `mimetype` 必须无压缩存储 + `META-INF/container.xml` +
//! `OEBPS/content.opf` + `OEBPS/nav.xhtml` + 章节 XHTML），直接复用依赖树里已有的 `zip` crate，
//! 不引入任何新依赖。

pub(crate) mod comic;
pub(crate) mod fb2;
pub(crate) mod mobi;

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::contract::gopath;
use crate::contract::json::Json;

/// Calibre 环境变量覆盖路径
pub const CALIBRE_PATH_ENV: &str = "ZPACK_CALIBRE_PATH";

/// Calibre 外部进程超时（5 分钟）
const CALIBRE_TIMEOUT: Duration = Duration::from_secs(300);

/// 纯 Rust 内置支持的源/目标文本格式（均可与 EPUB 互转）
const BUILTIN_TEXT_EXTS: [&str; 5] = [".txt", ".md", ".markdown", ".html", ".htm"];

/// Calibre 扩展支持的常见电子书格式
const CALIBRE_EXTS: [&str; 12] = [
    ".epub", ".mobi", ".azw3", ".azw", ".txt", ".md", ".markdown", ".html", ".htm", ".rtf",
    ".fb2", ".odt",
];

/// Windows 常见 Calibre 安装位置
const WINDOWS_CALIBRE_PATHS: [&str; 2] = [
    r"C:\Program Files\Calibre2\ebook-convert.exe",
    r"C:\Program Files (x86)\Calibre2\ebook-convert.exe",
];

/// macOS 常见 Calibre 安装位置
const MAC_CALIBRE_PATHS: [&str; 1] = ["/Applications/calibre.app/Contents/MacOS/ebook-convert"];

/// Linux 常见 Calibre 安装位置
const LINUX_CALIBRE_PATHS: [&str; 2] = ["/usr/bin/ebook-convert", "/usr/local/bin/ebook-convert"];

/// 过程日志回调
pub type Log<'a> = &'a dyn Fn(String);

/// 电子书引擎探测结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectReport {
    pub builtin_formats: Vec<&'static str>,
    pub calibre_available: bool,
    pub calibre_path: String,
    pub calibre_version: String,
}

impl DetectReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            (
                "builtin_formats",
                Json::Array(self.builtin_formats.iter().copied().map(Json::str).collect()),
            ),
            ("calibre_available", Json::Bool(self.calibre_available)),
        ];
        if !self.calibre_path.is_empty() {
            fields.push(("calibre_path", Json::str(self.calibre_path.clone())));
        }
        if !self.calibre_version.is_empty() {
            fields.push(("calibre_version", Json::str(self.calibre_version.clone())));
        }
        Json::object(fields)
    }
}

/// 电子书转换结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertReport {
    pub input: String,
    pub output: String,
    pub source_format: String,
    pub target_format: String,
    pub engine: &'static str,
    pub chapter_count: usize,
    pub size_bytes: u64,
}

impl ConvertReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("source_format", Json::str(self.source_format.clone())),
            ("target_format", Json::str(self.target_format.clone())),
            ("engine", Json::str(self.engine)),
            ("chapter_count", Json::Int(self.chapter_count as i64)),
            (
                "size_bytes",
                Json::Int(i64::try_from(self.size_bytes).unwrap_or(i64::MAX)),
            ),
        ])
    }
}

/// 转换选项
#[derive(Debug, Clone, Default)]
pub struct ConvertOptions {
    pub title: String,
    pub author: String,
    pub calibre_path: Option<String>,
}

/// 探测内置能力与本机 Calibre
pub fn detect(explicit_calibre: Option<&str>) -> DetectReport {
    let found = find_calibre(explicit_calibre);
    let (calibre_available, calibre_path, calibre_version) = match found {
        Some(path) => {
            let version = probe_calibre_version(&path);
            (true, path, version)
        }
        None => (false, String::new(), String::new()),
    };
    DetectReport {
        builtin_formats: vec![
            "epub", "txt", "md", "html", "mobi", "azw3", "azw", "fb2", "cbz", "cbr", "pdf",
        ],
        calibre_available,
        calibre_path,
        calibre_version,
    }
}

/// 电子书转换入口：内置纯 Rust 优先（TXT/MD/HTML/FB2 ↔ EPUB、MOBI/AZW3 → EPUB/TXT/MD/HTML/FB2、CBZ/CBR ↔ PDF/EPUB）；其余走本机 Calibre
pub fn convert(
    input: &str,
    output: &str,
    options: &ConvertOptions,
    log: Log<'_>,
) -> Result<ConvertReport, String> {
    let input_meta = std::fs::metadata(input).map_err(|_| format!("路径不存在: {input}"))?;
    let src_ext = if input.to_ascii_lowercase().ends_with(".fb2.zip") {
        ".fbz".to_string()
    } else {
        gopath::ext(input).to_lowercase()
    };
    let dst_ext = gopath::ext(output).to_lowercase();
    if dst_ext.is_empty() || (src_ext.is_empty() && !input_meta.is_dir()) {
        return Err(
            "输入与输出均须带明确扩展名（如 .epub / .txt / .md / .html / .mobi / .azw3 / .fb2 / .cbz / .pdf）"
                .to_string(),
        );
    }

    // 1. 漫画包家族（CBZ / CBR / CB7 / CBT → PDF / EPUB / CBZ；或 目录 / 插画 EPUB → CBZ）
    if comic::is_comic_ext(&src_ext) {
        let pages = comic::convert_comic_archive(
            input,
            output,
            &dst_ext,
            &options.title,
            &options.author,
            log,
        )?;
        return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", pages));
    }
    if dst_ext == ".cbz" {
        let src_label = if input_meta.is_dir() { "dir" } else { &src_ext };
        let pages = comic::convert_to_cbz(input, output, &src_ext)?;
        return Ok(build_report(input, output, src_label, &dst_ext, "builtin", pages));
    }

    // 2. 纯内置 MOBI / AZW / AZW3 读取 → EPUB / TXT / MD / HTML / FB2
    if matches!(src_ext.as_str(), ".mobi" | ".azw" | ".azw3")
        && (dst_ext == ".epub" || dst_ext == ".fb2" || BUILTIN_TEXT_EXTS.contains(&dst_ext.as_str()))
    {
        match mobi::read_mobi_file(input) {
            Ok(parsed) => {
                let chapters = convert_parsed_chapters_to_target(
                    &parsed.title,
                    &parsed.author,
                    parsed.chapters,
                    output,
                    &dst_ext,
                    options,
                    log,
                )?;
                return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", chapters));
            }
            Err(mobi_err) => {
                // 若遇罕见旧版 HUFF/CDIC 压缩且本机恰有 Calibre，则平滑交由 Calibre 兜底
                if find_calibre(options.calibre_path.as_deref()).is_none() {
                    return Err(mobi_err);
                }
                log(format!("内置 MOBI 读取受限（{mobi_err}），自动切换本机 Calibre"));
            }
        }
    }

    // 3. 纯内置 FB2 / FBZ 读取 → EPUB / TXT / MD / HTML / FB2
    if matches!(src_ext.as_str(), ".fb2" | ".fbz")
        && (dst_ext == ".epub" || dst_ext == ".fb2" || BUILTIN_TEXT_EXTS.contains(&dst_ext.as_str()))
    {
        let parsed = fb2::read_fb2_file(input)?;
        let chapters = convert_parsed_chapters_to_target(
            &parsed.title,
            &parsed.author,
            parsed.chapters,
            output,
            &dst_ext,
            options,
            log,
        )?;
        return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", chapters));
    }

    // 4. 任意内置源（EPUB / TXT / MD / HTML）写出为 .fb2
    if dst_ext == ".fb2" && (src_ext == ".epub" || BUILTIN_TEXT_EXTS.contains(&src_ext.as_str())) {
        let chapters = convert_builtin_source_to_fb2(input, output, &src_ext, options, log)?;
        return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", chapters));
    }

    let builtin_to_epub = dst_ext == ".epub" && BUILTIN_TEXT_EXTS.contains(&src_ext.as_str());
    let builtin_from_epub = src_ext == ".epub" && BUILTIN_TEXT_EXTS.contains(&dst_ext.as_str());
    let builtin_text_to_text =
        BUILTIN_TEXT_EXTS.contains(&src_ext.as_str()) && BUILTIN_TEXT_EXTS.contains(&dst_ext.as_str());

    if builtin_to_epub {
        let chapters = convert_text_to_epub(input, output, &src_ext, options, log)?;
        return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", chapters));
    }
    if builtin_from_epub {
        let chapters = convert_epub_to_text(input, output, &dst_ext, log)?;
        return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", chapters));
    }
    if builtin_text_to_text {
        convert_text_to_text(input, output, &src_ext, &dst_ext, options)?;
        return Ok(build_report(input, output, &src_ext, &dst_ext, "builtin", 1));
    }

    if !CALIBRE_EXTS.contains(&src_ext.as_str()) || !CALIBRE_EXTS.contains(&dst_ext.as_str()) {
        return Err(format!(
            "暂不支持电子书格式转换：{src_ext} → {dst_ext}（内置支持 txt/md/html ↔ epub；装有 Calibre 时支持 mobi/azw3/fb2/rtf）"
        ));
    }

    let Some(calibre_bin) = find_calibre(options.calibre_path.as_deref()) else {
        return Err(format!(
            "{src_ext} → {dst_ext} 需要本机安装 Calibre（未找到 ebook-convert；内置引擎支持 txt/md/html ↔ epub 零依赖互转）"
        ));
    };
    log(format!("使用本机 Calibre 转换: {calibre_bin}"));
    run_calibre(&calibre_bin, input, output, options)?;
    Ok(build_report(input, output, &src_ext, &dst_ext, "calibre", 0))
}

fn build_report(
    input: &str,
    output: &str,
    src_ext: &str,
    dst_ext: &str,
    engine: &'static str,
    chapter_count: usize,
) -> ConvertReport {
    let size_bytes = std::fs::metadata(output).map_or(0, |meta| meta.len());
    ConvertReport {
        input: input.to_string(),
        output: output.to_string(),
        source_format: src_ext.trim_start_matches('.').to_string(),
        target_format: dst_ext.trim_start_matches('.').to_string(),
        engine,
        chapter_count,
        size_bytes,
    }
}

/// 一章的结构：标题与正文 XHTML 片段
pub(crate) struct Chapter {
    pub(crate) title: String,
    pub(crate) body_html: String,
}

fn convert_parsed_chapters_to_target(
    parsed_title: &str,
    parsed_author: &str,
    raw_chapters: Vec<(String, String)>,
    output: &str,
    dst_ext: &str,
    options: &ConvertOptions,
    log: Log<'_>,
) -> Result<usize, String> {
    let effective_title = if !options.title.trim().is_empty() {
        options.title.trim()
    } else if !parsed_title.trim().is_empty() {
        parsed_title.trim()
    } else {
        "电子书"
    };
    let effective_author = if !options.author.trim().is_empty() {
        options.author.trim()
    } else if !parsed_author.trim().is_empty() {
        parsed_author.trim()
    } else {
        "zpack"
    };
    let count = raw_chapters.len().max(1);
    log(format!("内置引擎解析出 {count} 章内容"));

    match dst_ext {
        ".epub" => {
            let chapters: Vec<Chapter> = raw_chapters
                .into_iter()
                .map(|(title, body_html)| Chapter { title, body_html })
                .collect();
            write_epub_atomic(output, effective_title, effective_author, &chapters)?;
        }
        ".fb2" => {
            let xml = fb2::encode_fb2_xml(effective_title, effective_author, &raw_chapters);
            write_string_atomic(output, &xml)?;
        }
        ".html" | ".htm" => {
            let sections: Vec<String> = raw_chapters.into_iter().map(|(_, html)| html).collect();
            let doc = format!(
                "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head><meta charset=\"utf-8\"><title>{}</title><style>body{{max-width:780px;margin:2rem auto;padding:0 1.2rem;line-height:1.8;font-family:system-ui,sans-serif;}}</style></head>\n<body>\n{}\n</body>\n</html>\n",
                escape_xml(effective_title),
                sections.join("\n<hr/>\n")
            );
            write_string_atomic(output, &doc)?;
        }
        ".md" | ".markdown" => {
            let sections: Vec<String> = raw_chapters
                .into_iter()
                .map(|(_, html)| html_to_markdown(&html))
                .filter(|s| !s.trim().is_empty())
                .collect();
            write_string_atomic(output, &sections.join("\n\n"))?;
        }
        _ => {
            let sections: Vec<String> = raw_chapters
                .into_iter()
                .map(|(_, html)| html_to_plain_text(&html))
                .filter(|s| !s.trim().is_empty())
                .collect();
            write_string_atomic(output, &sections.join("\n\n"))?;
        }
    }
    Ok(count)
}

fn convert_builtin_source_to_fb2(
    input: &str,
    output: &str,
    src_ext: &str,
    options: &ConvertOptions,
    log: Log<'_>,
) -> Result<usize, String> {
    let fallback_title = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("电子书")
        .to_string();
    let title = if options.title.trim().is_empty() {
        fallback_title.clone()
    } else {
        options.title.trim().to_string()
    };
    let author = if options.author.trim().is_empty() {
        "zpack".to_string()
    } else {
        options.author.trim().to_string()
    };

    let pairs: Vec<(String, String)> = if src_ext == ".epub" {
        let file =
            std::fs::File::open(input).map_err(|io_err| format!("打开 EPUB 失败: {io_err}"))?;
        let mut archive =
            ZipArchive::new(file).map_err(|zip_err| format!("无效的 EPUB: {zip_err}"))?;
        let opf_path = read_zip_string(&mut archive, "META-INF/container.xml")
            .and_then(|xml| extract_attr(&xml, "full-path"))
            .unwrap_or_else(|| "OEBPS/content.opf".to_string());
        let opf_dir = opf_path
            .rsplit_once('/')
            .map(|(prefix, _)| prefix.to_string())
            .unwrap_or_default();
        let paths = match read_zip_string(&mut archive, &opf_path) {
            Some(opf_xml) => parse_opf_spine_paths(&opf_xml, &opf_dir),
            None => collect_fallback_xhtml_paths(&archive),
        };
        let mut list = Vec::new();
        for (idx, p) in paths.iter().enumerate() {
            if let Some(xhtml) = read_zip_string(&mut archive, p) {
                list.push((format!("第 {} 章", idx + 1), extract_html_body(&xhtml)));
            }
        }
        list
    } else {
        let raw_bytes =
            std::fs::read(input).map_err(|io_err| format!("读取源文件失败: {io_err}"))?;
        let (raw, _) = crate::media::studio::decode_text_smart(&raw_bytes);
        let chs = match src_ext {
            ".md" | ".markdown" => markdown_to_chapters(&raw, &title),
            ".html" | ".htm" => vec![Chapter {
                title: title.clone(),
                body_html: extract_html_body(&raw),
            }],
            _ => plain_text_to_chapters(&raw, &title),
        };
        chs.into_iter().map(|c| (c.title, c.body_html)).collect()
    };

    let count = pairs.len().max(1);
    log(format!("按 {count} 章导出 FictionBook 2.0 (.fb2)"));
    let xml = fb2::encode_fb2_xml(&title, &author, &pairs);
    write_string_atomic(output, &xml)?;
    Ok(count)
}

/// TXT / Markdown / HTML → 标准 EPUB 3（自动识别 UTF-8 / UTF-16 / GBK 中文文本）
fn convert_text_to_epub(
    input: &str,
    output: &str,
    src_ext: &str,
    options: &ConvertOptions,
    log: Log<'_>,
) -> Result<usize, String> {
    let raw_bytes = std::fs::read(input).map_err(|io_err| format!("读取源文件失败: {io_err}"))?;
    let (raw, detected_encoding) = crate::media::studio::decode_text_smart(&raw_bytes);
    if detected_encoding != "utf-8" {
        log(format!("检测到 {detected_encoding} 编码文本，已自动转为 UTF-8"));
    }
    let default_title = Path::new(input)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("电子书");
    let book_title = if options.title.trim().is_empty() {
        default_title.to_string()
    } else {
        options.title.trim().to_string()
    };
    let book_author = if options.author.trim().is_empty() {
        "zpack".to_string()
    } else {
        options.author.trim().to_string()
    };

    let chapters = match src_ext {
        ".md" | ".markdown" => markdown_to_chapters(&raw, &book_title),
        ".html" | ".htm" => vec![Chapter {
            title: book_title.clone(),
            body_html: extract_html_body(&raw),
        }],
        _ => plain_text_to_chapters(&raw, &book_title),
    };
    let chapter_count = chapters.len();
    log(format!("按 {chapter_count} 章打包标准 EPUB 3"));

    write_epub_atomic(output, &book_title, &book_author, &chapters)?;
    Ok(chapter_count)
}

/// 按空行/章节标题拆纯文本为章节
fn plain_text_to_chapters(text: &str, fallback_title: &str) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut current_title = fallback_title.to_string();
    let mut current_paragraphs: Vec<String> = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if looks_like_chapter_heading(trimmed) {
            if !current_paragraphs.is_empty() {
                chapters.push(Chapter {
                    title: current_title,
                    body_html: current_paragraphs.join("\n"),
                });
                current_paragraphs.clear();
            }
            current_title = trimmed.to_string();
            current_paragraphs.push(format!("<h1>{}</h1>", escape_xml(trimmed)));
        } else if !trimmed.is_empty() {
            current_paragraphs.push(format!("<p>{}</p>", escape_xml(trimmed)));
        }
    }
    if !current_paragraphs.is_empty() || chapters.is_empty() {
        let body = if current_paragraphs.is_empty() {
            "<p></p>".to_string()
        } else {
            current_paragraphs.join("\n")
        };
        chapters.push(Chapter {
            title: current_title,
            body_html: body,
        });
    }
    chapters
}

/// 常见中英文章节行识别（如「第一章 ...」「第12节 ...」「Chapter 1 ...」）
fn looks_like_chapter_heading(line: &str) -> bool {
    if line.is_empty() || line.chars().count() > 48 {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("chapter ") || lower.starts_with("part ") {
        return true;
    }
    if let Some(rest) = line.strip_prefix('第') {
        return rest.contains('章') || rest.contains('节') || rest.contains('回');
    }
    false
}

/// 轻量 Markdown → 章节 XHTML（按一级 `#` 标题切章，支持标题/无序列表/引用/代码块/段落）
pub(crate) fn markdown_to_chapters(markdown: &str, fallback_title: &str) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut current_title = fallback_title.to_string();
    let mut html_lines: Vec<String> = Vec::new();
    let mut in_code_block = false;
    let mut code_buffer: Vec<String> = Vec::new();

    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if in_code_block {
                html_lines.push(format!(
                    "<pre><code>{}</code></pre>",
                    escape_xml(&code_buffer.join("\n"))
                ));
                code_buffer.clear();
                in_code_block = false;
            } else {
                in_code_block = true;
            }
            continue;
        }
        if in_code_block {
            code_buffer.push(line.to_string());
            continue;
        }
        if let Some(h1) = trimmed.strip_prefix("# ") {
            if !html_lines.is_empty() {
                chapters.push(Chapter {
                    title: current_title,
                    body_html: html_lines.join("\n"),
                });
                html_lines.clear();
            }
            current_title = h1.trim().to_string();
            html_lines.push(format!("<h1>{}</h1>", escape_xml(&current_title)));
        } else if let Some(h2) = trimmed.strip_prefix("## ") {
            html_lines.push(format!("<h2>{}</h2>", escape_xml(h2.trim())));
        } else if let Some(h3) = trimmed.strip_prefix("### ") {
            html_lines.push(format!("<h3>{}</h3>", escape_xml(h3.trim())));
        } else if let Some(quote) = trimmed.strip_prefix("> ") {
            html_lines.push(format!("<blockquote><p>{}</p></blockquote>", escape_xml(quote.trim())));
        } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            html_lines.push(format!("<p>• {}</p>", escape_xml(item.trim())));
        } else if !trimmed.is_empty() {
            html_lines.push(format!("<p>{}</p>", escape_xml(trimmed)));
        }
    }
    if in_code_block && !code_buffer.is_empty() {
        html_lines.push(format!(
            "<pre><code>{}</code></pre>",
            escape_xml(&code_buffer.join("\n"))
        ));
    }
    if !html_lines.is_empty() || chapters.is_empty() {
        chapters.push(Chapter {
            title: current_title,
            body_html: if html_lines.is_empty() {
                "<p></p>".to_string()
            } else {
                html_lines.join("\n")
            },
        });
    }
    chapters
}

/// 抽取 HTML 文档 `<body>...</body>` 内部内容（若无 body 标签则取全文）
pub(crate) fn extract_html_body(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if let Some(body_start) = lower.find("<body")
        && let Some(tag_end_rel) = lower[body_start..].find('>')
    {
        let content_start = body_start + tag_end_rel + 1;
        let content_end = lower[content_start..]
            .find("</body>")
            .map_or(html.len(), |rel| content_start + rel);
        return html[content_start..content_end].trim().to_string();
    }
    html.trim().to_string()
}

/// 写出符合 EPUB 3 规范的 ZIP 容器（先落同目录临时文件，成功再改名）
fn write_epub_atomic(
    output: &str,
    title: &str,
    author: &str,
    chapters: &[Chapter],
) -> Result<(), String> {
    let out_path = Path::new(output);
    let parent = out_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let suffix: u32 = rand::RngExt::random(&mut rand::rng());
    let temp_path = parent.join(format!(".zpack-epub-{suffix}.tmp"));

    let write_res = (|| -> Result<(), String> {
        let file = std::fs::File::create(&temp_path)
            .map_err(|io_err| format!("创建临时 EPUB 失败: {io_err}"))?;
        let mut archive = ZipWriter::new(file);

        // EPUB 规范铁律：第一个条目必须是无压缩存储的 mimetype
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        write_zip_entry(&mut archive, "mimetype", stored, b"application/epub+zip", "写入 mimetype 失败")?;

        let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;
        write_zip_entry(
            &mut archive,
            "META-INF/container.xml",
            deflated,
            container_xml.as_bytes(),
            "写入 container.xml 失败",
        )?;

        let css = "body { font-family: serif; line-height: 1.75; margin: 1.2em; }\nh1, h2, h3 { line-height: 1.35; }\np { text-indent: 0; margin: 0.6em 0; }\npre { white-space: pre-wrap; background: #f4f4f5; padding: 0.75em; border-radius: 4px; }\n";
        write_zip_entry(
            &mut archive,
            "OEBPS/style.css",
            deflated,
            css.as_bytes(),
            "写入样式表失败",
        )?;

        let mut manifest_items = String::new();
        let mut spine_items = String::new();
        let mut nav_items = String::new();

        for (idx, chapter) in chapters.iter().enumerate() {
            let num = idx + 1;
            let file_name = format!("chapter-{num:03}.xhtml");
            let id = format!("ch{num:03}");
            let xhtml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh-CN">
<head>
  <meta charset="utf-8"/>
  <title>{}</title>
  <link rel="stylesheet" type="text/css" href="style.css"/>
</head>
<body>
{}
</body>
</html>
"#,
                escape_xml(&chapter.title),
                chapter.body_html
            );
            write_zip_entry(
                &mut archive,
                &format!("OEBPS/{file_name}"),
                deflated,
                xhtml.as_bytes(),
                &format!("写入章节 {num} 失败"),
            )?;

            manifest_items.push_str(&format!(
                "    <item id=\"{id}\" href=\"{file_name}\" media-type=\"application/xhtml+xml\"/>\n"
            ));
            spine_items.push_str(&format!("    <itemref idref=\"{id}\"/>\n"));
            nav_items.push_str(&format!(
                "      <li><a href=\"{file_name}\">{}</a></li>\n",
                escape_xml(&chapter.title)
            ));
        }

        let nav_xhtml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN">
<head><meta charset="utf-8"/><title>目录</title></head>
<body>
  <nav epub:type="toc" id="toc">
    <h1>目录</h1>
    <ol>
{nav_items}    </ol>
  </nav>
</body>
</html>
"#
        );
        write_zip_entry(
            &mut archive,
            "OEBPS/nav.xhtml",
            deflated,
            nav_xhtml.as_bytes(),
            "写入目录失败",
        )?;

        let book_id = format!("urn:zpack:epub:{suffix}");
        let opf = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="bookid">{book_id}</dc:identifier>
    <dc:title>{}</dc:title>
    <dc:creator>{}</dc:creator>
    <dc:language>zh-CN</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="css" href="style.css" media-type="text/css"/>
{manifest_items}  </manifest>
  <spine>
{spine_items}  </spine>
</package>
"#,
            escape_xml(title),
            escape_xml(author)
        );
        write_zip_entry(
            &mut archive,
            "OEBPS/content.opf",
            deflated,
            opf.as_bytes(),
            "写入 OPF 清单失败",
        )?;

        archive
            .finish()
            .map_err(|zip_err| format!("封装 EPUB 失败: {zip_err}"))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }
    if let Err(rename_err) = rename_replacing(&temp_path, Path::new(output)) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!("写出 EPUB 失败: {rename_err}"));
    }
    Ok(())
}

pub(crate) fn write_zip_entry(
    archive: &mut ZipWriter<std::fs::File>,
    entry_name: &str,
    options: SimpleFileOptions,
    content: &[u8],
    error_context: &str,
) -> Result<(), String> {
    archive
        .start_file(entry_name, options)
        .map_err(|zip_err| format!("{error_context}: {zip_err}"))?;
    archive
        .write_all(content)
        .map_err(|io_err| format!("{error_context}: {io_err}"))?;
    Ok(())
}

/// EPUB → TXT / Markdown / HTML（按 OPF spine 真实阅读顺序解析）
fn convert_epub_to_text(
    input: &str,
    output: &str,
    dst_ext: &str,
    log: Log<'_>,
) -> Result<usize, String> {
    let file = std::fs::File::open(input).map_err(|io_err| format!("打开 EPUB 失败: {io_err}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|zip_err| format!("不是有效的 EPUB 文件: {zip_err}"))?;

    let opf_path = read_zip_string(&mut archive, "META-INF/container.xml")
        .and_then(|xml| extract_attr(&xml, "full-path"))
        .unwrap_or_else(|| "OEBPS/content.opf".to_string());
    let opf_dir = opf_path
        .rsplit_once('/')
        .map(|(prefix, _)| prefix.to_string())
        .unwrap_or_default();

    let chapter_paths = match read_zip_string(&mut archive, &opf_path) {
        Some(opf_xml) => parse_opf_spine_paths(&opf_xml, &opf_dir),
        None => collect_fallback_xhtml_paths(&archive),
    };
    let chapter_paths = if chapter_paths.is_empty() {
        collect_fallback_xhtml_paths(&archive)
    } else {
        chapter_paths
    };
    if chapter_paths.is_empty() {
        return Err("EPUB 中未找到任何章节 XHTML 内容".to_string());
    }
    log(format!("按阅读顺序解析 EPUB：共 {} 章", chapter_paths.len()));

    let mut sections: Vec<String> = Vec::with_capacity(chapter_paths.len());
    for entry_path in &chapter_paths {
        let Some(xhtml) = read_zip_string(&mut archive, entry_path) else {
            continue;
        };
        let converted = match dst_ext {
            ".html" | ".htm" => extract_html_body(&xhtml),
            ".md" | ".markdown" => html_to_markdown(&xhtml),
            _ => html_to_plain_text(&xhtml),
        };
        if !converted.trim().is_empty() {
            sections.push(converted.trim().to_string());
        }
    }

    let final_text = if dst_ext == ".html" || dst_ext == ".htm" {
        let title = Path::new(input)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("电子书");
        format!(
            "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head><meta charset=\"utf-8\"><title>{}</title><style>body{{max-width:780px;margin:2rem auto;padding:0 1.2rem;line-height:1.8;font-family:system-ui,sans-serif;}}</style></head>\n<body>\n{}\n</body>\n</html>\n",
            escape_xml(title),
            sections.join("\n<hr/>\n")
        )
    } else {
        sections.join("\n\n")
    };

    write_string_atomic(output, &final_text)?;
    Ok(chapter_paths.len())
}

/// TXT / Markdown / HTML 之间直接互转（自动识别 UTF-8 / UTF-16 / GBK）
fn convert_text_to_text(
    input: &str,
    output: &str,
    src_ext: &str,
    dst_ext: &str,
    options: &ConvertOptions,
) -> Result<(), String> {
    let raw_bytes = std::fs::read(input).map_err(|io_err| format!("读取源文件失败: {io_err}"))?;
    let (raw, _) = crate::media::studio::decode_text_smart(&raw_bytes);
    let title = if options.title.trim().is_empty() {
        Path::new(input)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("文档")
            .to_string()
    } else {
        options.title.trim().to_string()
    };
    let rendered = match (src_ext, dst_ext) {
        (".html" | ".htm", ".txt") => html_to_plain_text(&raw),
        (".html" | ".htm", ".md" | ".markdown") => html_to_markdown(&raw),
        (".md" | ".markdown", ".html" | ".htm") => {
            let chapters = markdown_to_chapters(&raw, &title);
            let body: Vec<String> = chapters.into_iter().map(|ch| ch.body_html).collect();
            format!(
                "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head><meta charset=\"utf-8\"><title>{}</title></head>\n<body>\n{}\n</body>\n</html>\n",
                escape_xml(&title),
                body.join("\n")
            )
        }
        (".txt", ".html" | ".htm") => {
            let chapters = plain_text_to_chapters(&raw, &title);
            let body: Vec<String> = chapters.into_iter().map(|ch| ch.body_html).collect();
            format!(
                "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head><meta charset=\"utf-8\"><title>{}</title></head>\n<body>\n{}\n</body>\n</html>\n",
                escape_xml(&title),
                body.join("\n")
            )
        }
        _ => raw,
    };
    write_string_atomic(output, &rendered)
}

fn read_zip_string(archive: &mut ZipArchive<std::fs::File>, name: &str) -> Option<String> {
    let mut entry = archive.by_name(name).ok()?;
    let mut text = String::new();
    entry.read_to_string(&mut text).ok()?;
    Some(text)
}

/// 从 XML 标签片段提取指定属性值（支持双引号与单引号）
fn extract_attr(snippet: &str, attr_name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{attr_name}={quote}");
        if let Some(start) = snippet.find(&needle) {
            let rest = &snippet[start + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

/// 解析 OPF `<manifest>` 与 `<spine>`，返回按阅读顺序排列的 ZIP 内路径
fn parse_opf_spine_paths(opf_xml: &str, opf_dir: &str) -> Vec<String> {
    let mut manifest: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for segment in opf_xml.split("<item").skip(1) {
        let Some((tag_body, _)) = segment.split_once('>') else {
            continue;
        };
        if tag_body.starts_with("ref") {
            continue;
        }
        if let (Some(id), Some(href)) = (extract_attr(tag_body, "id"), extract_attr(tag_body, "href")) {
            let full = if opf_dir.is_empty() {
                href
            } else {
                format!("{opf_dir}/{href}")
            };
            manifest.insert(id, full);
        }
    }
    let mut ordered = Vec::new();
    for segment in opf_xml.split("<itemref").skip(1) {
        let Some((tag_body, _)) = segment.split_once('>') else {
            continue;
        };
        if let Some(idref) = extract_attr(tag_body, "idref")
            && let Some(path) = manifest.get(&idref)
        {
            ordered.push(path.clone());
        }
    }
    ordered
}

fn collect_fallback_xhtml_paths(archive: &ZipArchive<std::fs::File>) -> Vec<String> {
    let mut paths: Vec<String> = archive
        .file_names()
        .flatten()
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            (lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm"))
                && !lower.ends_with("nav.xhtml")
        })
        .map(|cow| cow.into_owned())
        .collect();
    paths.sort();
    paths
}

pub(crate) fn html_to_plain_text(html: &str) -> String {
    let body = extract_html_body(html);
    let mut output = String::with_capacity(body.len());
    let mut in_tag = false;
    let mut tag_name = String::new();
    for ch in body.chars() {
        if ch == '<' {
            in_tag = true;
            tag_name.clear();
            continue;
        }
        if ch == '>' {
            in_tag = false;
            let lower = tag_name.trim().to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "/p" | "/div" | "/h1" | "/h2" | "/h3" | "/h4" | "/li" | "br" | "br/" | "/blockquote"
            ) {
                output.push('\n');
            }
            continue;
        }
        if in_tag {
            tag_name.push(ch);
        } else {
            output.push(ch);
        }
    }
    unescape_xml(&output)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(crate) fn html_to_markdown(html: &str) -> String {
    let body = extract_html_body(html);
    let mut output = String::with_capacity(body.len());
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in body.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if ch == '>' {
            in_tag = false;
            let tag = tag_buf
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match tag.as_str() {
                "h1" => output.push_str("\n# "),
                "h2" => output.push_str("\n## "),
                "h3" => output.push_str("\n### "),
                "li" => output.push_str("\n- "),
                "/h1" | "/h2" | "/h3" | "/p" | "/div" | "/li" | "br" | "br/" => {
                    output.push('\n');
                }
                _ => {}
            }
            continue;
        }
        if in_tag {
            tag_buf.push(ch);
        } else {
            output.push(ch);
        }
    }
    unescape_xml(&output)
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn unescape_xml(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn write_string_atomic(output: &str, content: &str) -> Result<(), String> {
    let path = Path::new(output);
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let suffix: u32 = rand::RngExt::random(&mut rand::rng());
    let temp_path = parent.join(format!(".zpack-ebook-{suffix}.tmp"));
    let write_res = std::fs::write(&temp_path, content.as_bytes());
    if let Err(io_err) = write_res {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!("写出失败: {io_err}"));
    }
    if let Err(rename_err) = rename_replacing(&temp_path, Path::new(output)) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!("写出失败: {rename_err}"));
    }
    Ok(())
}

/// 跨平台覆盖式改名（Windows 上 `std::fs::rename` 遇已存在目标会报错，先删旧目标再改名）
fn rename_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if to.exists() {
        let _ = std::fs::remove_file(to);
    }
    std::fs::rename(from, to)
}

/// 查找本机 Calibre `ebook-convert`
fn find_calibre(explicit: Option<&str>) -> Option<String> {
    if let Some(given) = explicit.filter(|path| !path.trim().is_empty()) {
        return resolve_calibre_candidate(given);
    }
    if let Ok(env_val) = std::env::var(CALIBRE_PATH_ENV)
        && !env_val.trim().is_empty()
        && let Some(found) = resolve_calibre_candidate(&env_val)
    {
        return Some(found);
    }
    let path_names: &[&str] = if cfg!(windows) {
        &["ebook-convert.exe", "ebook-convert"]
    } else {
        &["ebook-convert"]
    };
    if let Some(on_path) = crate::office::process::find_on_path(path_names) {
        return Some(on_path);
    }
    let fallbacks: &[&str] = if cfg!(windows) {
        &WINDOWS_CALIBRE_PATHS
    } else if cfg!(target_os = "macos") {
        &MAC_CALIBRE_PATHS
    } else {
        &LINUX_CALIBRE_PATHS
    };
    fallbacks
        .iter()
        .find(|candidate| std::fs::metadata(candidate).is_ok_and(|meta| meta.is_file()))
        .map(|candidate| (*candidate).to_string())
}

fn resolve_calibre_candidate(raw: &str) -> Option<String> {
    let path = PathBuf::from(raw.trim());
    if path.is_file() {
        return Some(path.to_string_lossy().into_owned());
    }
    if path.is_dir() {
        let candidates = if cfg!(windows) {
            vec![path.join("ebook-convert.exe")]
        } else {
            vec![
                path.join("ebook-convert"),
                path.join("Contents").join("MacOS").join("ebook-convert"),
            ]
        };
        return candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .map(|candidate| candidate.to_string_lossy().into_owned());
    }
    None
}

fn probe_calibre_version(program: &str) -> String {
    let mut cmd = Command::new(program);
    cmd.arg("--version");
    match crate::process::run(&mut cmd, "Calibre", Some(Duration::from_secs(10))) {
        Ok(output) if output.exit_code == 0 => output
            .stdout_text()
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn run_calibre(
    program: &str,
    input: &str,
    output: &str,
    options: &ConvertOptions,
) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.arg(input).arg(output);
    if !options.title.trim().is_empty() {
        cmd.arg("--title").arg(options.title.trim());
    }
    if !options.author.trim().is_empty() {
        cmd.arg("--authors").arg(options.author.trim());
    }
    let output_run = crate::process::run(&mut cmd, "Calibre", Some(CALIBRE_TIMEOUT))?;
    if output_run.exit_code != 0 {
        return Err(format!("Calibre 转换失败：{}", output_run.last_line()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Markdown → EPUB → TXT / MD 全程纯 Rust 零依赖往返验证
    #[test]
    fn markdown_epub_roundtrip_builtin() {
        let dir = std::env::temp_dir().join(format!("zpack-ebook-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");

        let md_path = dir.join("novel.md");
        let epub_path = dir.join("novel.epub");
        let txt_path = dir.join("novel.txt");
        std::fs::write(
            &md_path,
            "# 第一章 启程\n\n风起于青萍之末。\n\n# 第二章 远航\n\n星河长明。\n",
        )
        .expect("写源 MD");

        let opts = ConvertOptions {
            title: "测试书目".to_string(),
            author: "测试作者".to_string(),
            calibre_path: None,
        };
        let to_epub = convert(
            &md_path.to_string_lossy(),
            &epub_path.to_string_lossy(),
            &opts,
            &|_| {},
        )
        .expect("MD 转 EPUB");
        assert_eq!(to_epub.engine, "builtin");
        assert_eq!(to_epub.chapter_count, 2);
        assert!(to_epub.size_bytes > 0);

        let to_txt = convert(
            &epub_path.to_string_lossy(),
            &txt_path.to_string_lossy(),
            &ConvertOptions::default(),
            &|_| {},
        )
        .expect("EPUB 转 TXT");
        assert_eq!(to_txt.engine, "builtin");
        assert_eq!(to_txt.chapter_count, 2);

        let extracted = std::fs::read_to_string(&txt_path).expect("读 TXT");
        assert!(extracted.contains("风起于青萍之末"), "文本: {extracted}");
        assert!(extracted.contains("星河长明"), "文本: {extracted}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gbk_txt_to_epub_preserves_chinese_text() {
        let dir = std::env::temp_dir().join(format!("zpack-ebook-gbk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let txt_path = dir.join("gbk_novel.txt");
        let epub_path = dir.join("gbk_novel.epub");
        let back_txt = dir.join("back.txt");
        // "第一章\n中文" 的 GBK 编码字节：第(B5DA) 一(D2BB) 章(D5C2) \n 中(D6D0) 文(CEC4)
        let gbk_bytes: &[u8] = &[
            0xB5, 0xDA, 0xD2, 0xBB, 0xD5, 0xC2, b'\n', 0xD6, 0xD0, 0xCE, 0xC4,
        ];
        std::fs::write(&txt_path, gbk_bytes).expect("写 GBK TXT");

        let report = convert(
            &txt_path.to_string_lossy(),
            &epub_path.to_string_lossy(),
            &ConvertOptions::default(),
            &|_| {},
        )
        .expect("GBK TXT 转 EPUB");
        assert_eq!(report.engine, "builtin");
        assert_eq!(report.chapter_count, 1);

        convert(
            &epub_path.to_string_lossy(),
            &back_txt.to_string_lossy(),
            &ConvertOptions::default(),
            &|_| {},
        )
        .expect("EPUB 转回 TXT");
        let roundtrip = std::fs::read_to_string(&back_txt).expect("读回 UTF-8 TXT");
        assert!(roundtrip.contains("第一章"), "往返结果: {roundtrip}");
        assert!(roundtrip.contains("中文"), "往返结果: {roundtrip}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
