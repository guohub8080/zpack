//! 纯 Rust 漫画书归档（`CBZ / CBR / CB7 / CBT`）与 `PDF / EPUB` 双向转换（零外部依赖）。
//!
//! - 读取：复用 `crate::archive::extract` 将 `.cbz`（ZIP）、`.cbr`（RAR）、`.cb7`（7z）、`.cbt`（TAR）安全解包至一次性临时目录，
//!   按自然数字序（`page_2.jpg < page_10.jpg`）收集全部漫画页图片；
//! - 写出：
//!   - `→ .pdf`：直接调用 `crate::pdf::extras::from_images` 逐页无损合成为自适应画幅 PDF；
//!   - `→ .epub`：封装带内嵌图片的插画级标准 EPUB 3；
//!   - `目录或 EPUB 内嵌图 → .cbz`：打包为标准无压缩/快速压缩 `.cbz` 漫画归档。

use std::cmp::Ordering;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::archive::{ExtractOptions, extract as extract_archive};
use crate::office::staged::RemoveTreeOnDrop;
use crate::office::xml_lite::{MAX_PACKAGE_ENTRY_BYTES, escape_xml};
use crate::tools::make_temp_dir;

/// 识别为漫画页面的图片扩展名
const COMIC_IMAGE_EXTS: [&str; 6] = ["jpg", "jpeg", "png", "webp", "gif", "bmp"];

/// 判断扩展名是否为漫画包格式
pub(crate) fn is_comic_ext(ext_lower: &str) -> bool {
    matches!(ext_lower, ".cbz" | ".cbr" | ".cb7" | ".cbt")
}

/// 将 `CBZ / CBR / CB7 / CBT` 转换为 `.pdf` 或 `.epub`
pub(crate) fn convert_comic_archive(
    input: &str,
    output: &str,
    dst_ext: &str,
    title: &str,
    author: &str,
    log: super::Log<'_>,
) -> Result<usize, String> {
    let unpack_dir = make_temp_dir("", "zpack-comic-in-")
        .map_err(|err| format!("创建漫画解包临时目录失败: {err}"))?;
    let _cleanup = RemoveTreeOnDrop::new(unpack_dir.clone());

    let extract_opts = ExtractOptions {
        archive_path: input.to_string(),
        output_dir: unpack_dir.to_string_lossy().into_owned(),
        force: true,
        jobs: 4,
        password: String::new(),
        password_resolver: None,
        temp_dir: String::new(),
    };
    extract_archive(&extract_opts, None).map_err(|err| format!("解包漫画归档失败: {err}"))?;

    let mut image_paths = Vec::new();
    collect_images_recursive(&unpack_dir, &mut image_paths);
    if image_paths.is_empty() {
        return Err("漫画归档内未找到任何图片页面（支持 jpg/png/webp/gif/bmp）".to_string());
    }
    image_paths.sort_by(|left, right| natural_path_cmp(left, right));
    let page_count = image_paths.len();
    log(format!("按自然页序识别到 {page_count} 页漫画图片"));

    match dst_ext {
        ".pdf" => {
            let input_strings: Vec<String> = image_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let log_adapter = |msg: String| log(msg);
            crate::pdf::extras::from_images(
                &input_strings,
                output,
                "auto",
                0.0,
                crate::pdf::extras::DEFAULT_IMAGE_PDF_QUALITY,
                &log_adapter,
            )
            .map_err(|err| err.to_string())?;
            Ok(page_count)
        }
        ".epub" => {
            write_comic_epub(output, title, author, &image_paths)?;
            Ok(page_count)
        }
        ".cbz" => {
            write_cbz_from_paths(output, &image_paths)?;
            Ok(page_count)
        }
        _ => Err(format!(
            "漫画包暂支持转换为 .pdf / .epub / .cbz，收到: {dst_ext}"
        )),
    }
}

/// 从插画 EPUB 或图片目录提取页面打包为 `.cbz`
pub(crate) fn convert_to_cbz(input: &str, output: &str, src_ext: &str) -> Result<usize, String> {
    let meta = std::fs::metadata(input).map_err(|_| format!("路径不存在: {input}"))?;
    if meta.is_dir() {
        let mut paths = Vec::new();
        collect_images_recursive(Path::new(input), &mut paths);
        if paths.is_empty() {
            return Err("指定目录中未找到任何图片文件".to_string());
        }
        paths.sort_by(|left, right| natural_path_cmp(left, right));
        write_cbz_from_paths(output, &paths)?;
        return Ok(paths.len());
    }

    if src_ext == ".epub" {
        let file = File::open(input).map_err(|err| format!("打开 EPUB 失败: {err}"))?;
        let mut archive = ZipArchive::new(file).map_err(|err| format!("无效的 EPUB: {err}"))?;
        let mut extracted: Vec<(String, Vec<u8>)> = Vec::new();
        for idx in 0..archive.len() {
            let entry = archive
                .by_index(idx)
                .map_err(|err| format!("读取 EPUB 条目失败: {err}"))?;
            if entry.is_dir() {
                continue;
            }
            let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
            if has_comic_image_ext(Path::new(&name)) {
                let mut bytes = Vec::new();
                entry
                    .take(MAX_PACKAGE_ENTRY_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|err| format!("读取 EPUB 内嵌图失败: {err}"))?;
                extracted.push((name, bytes));
            }
        }
        if extracted.is_empty() {
            return Err("该 EPUB 内不包含任何插画/漫画图片，无法转为 CBZ 漫画包".to_string());
        }
        extracted.sort_by(|(a, _), (b, _)| natural_str_cmp(a, b));
        write_cbz_from_buffers(output, &extracted)?;
        return Ok(extracted.len());
    }

    Err(format!("暂不支持将 {src_ext} 打包为 .cbz 漫画归档"))
}

fn collect_images_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .collect();
    children.sort();
    for path in children {
        let is_hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.') || n == "__MACOSX");
        if is_hidden {
            continue;
        }
        if path.is_dir() {
            collect_images_recursive(&path, out);
        } else if path.is_file() && has_comic_image_ext(&path) {
            out.push(path);
        }
    }
}

fn has_comic_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            COMIC_IMAGE_EXTS
                .iter()
                .any(|cand| cand.eq_ignore_ascii_case(ext))
        })
}

fn image_media_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        _ => "image/jpeg",
    }
}

fn write_cbz_from_paths(output: &str, paths: &[PathBuf]) -> Result<(), String> {
    let staged = crate::office::staged::StagedOutput::new(output);
    let file = File::create(staged.temp_path())
        .map_err(|err| format!("创建临时 CBZ 失败: {err}"))?;
    let mut zip = ZipWriter::new(file);
    // 图片已是压缩格式，直接 Stored 零损耗高速写入
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (idx, path) in paths.iter().enumerate() {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        let entry_name = format!("page-{:04}.{ext}", idx + 1);
        let bytes = std::fs::read(path).map_err(|err| format!("读取页面图片失败: {err}"))?;
        zip.start_file(&entry_name, stored)
            .map_err(|err| format!("写入 CBZ 条目失败: {err}"))?;
        zip.write_all(&bytes)
            .map_err(|err| format!("写入 CBZ 数据失败: {err}"))?;
    }
    zip.finish()
        .map_err(|err| format!("完成 CBZ 写入失败: {err}"))?;
    staged.commit()
}

fn write_cbz_from_buffers(output: &str, items: &[(String, Vec<u8>)]) -> Result<(), String> {
    let staged = crate::office::staged::StagedOutput::new(output);
    let file = File::create(staged.temp_path())
        .map_err(|err| format!("创建临时 CBZ 失败: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (idx, (orig_name, bytes)) in items.iter().enumerate() {
        let ext = Path::new(orig_name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        let entry_name = format!("page-{:04}.{ext}", idx + 1);
        zip.start_file(&entry_name, stored)
            .map_err(|err| format!("写入 CBZ 条目失败: {err}"))?;
        zip.write_all(bytes)
            .map_err(|err| format!("写入 CBZ 数据失败: {err}"))?;
    }
    zip.finish()
        .map_err(|err| format!("完成 CBZ 写入失败: {err}"))?;
    staged.commit()
}

fn write_comic_epub(
    output: &str,
    title: &str,
    author: &str,
    image_paths: &[PathBuf],
) -> Result<(), String> {
    let staged = crate::office::staged::StagedOutput::new(output);
    let file = File::create(staged.temp_path())
        .map_err(|err| format!("创建临时 EPUB 失败: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    super::write_zip_entry(&mut zip, "mimetype", stored, b"application/epub+zip", "写入 mimetype 失败")?;

    let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    super::write_zip_entry(
        &mut zip,
        "META-INF/container.xml",
        deflated,
        container_xml.as_bytes(),
        "写入 container.xml 失败",
    )?;

    let mut manifest = String::new();
    let mut spine = String::new();
    let mut nav = String::new();

    for (idx, img_path) in image_paths.iter().enumerate() {
        let num = idx + 1;
        let ext = img_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        let media = image_media_type(img_path);
        let img_href = format!("images/page-{num:04}.{ext}");
        let page_href = format!("page-{num:04}.xhtml");
        let img_bytes =
            std::fs::read(img_path).map_err(|err| format!("读取漫画页图片失败: {err}"))?;

        super::write_zip_entry(
            &mut zip,
            &format!("OEBPS/{img_href}"),
            stored,
            &img_bytes,
            "写入漫画图片失败",
        )?;

        let xhtml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><meta charset="utf-8"/><title>第 {num} 页</title>
<style>html,body{{margin:0;padding:0;text-align:center;background:#000;}}img{{max-width:100%;max-height:100vh;object-fit:contain;}}</style>
</head>
<body><img src="{img_href}" alt="Page {num}"/></body>
</html>"#
        );
        super::write_zip_entry(
            &mut zip,
            &format!("OEBPS/{page_href}"),
            deflated,
            xhtml.as_bytes(),
            "写入漫画 XHTML 失败",
        )?;

        let cover_prop = if idx == 0 {
            " properties=\"cover-image\""
        } else {
            ""
        };
        manifest.push_str(&format!(
            "    <item id=\"img{num:04}\" href=\"{img_href}\" media-type=\"{media}\"{cover_prop}/>\n"
        ));
        manifest.push_str(&format!(
            "    <item id=\"pg{num:04}\" href=\"{page_href}\" media-type=\"application/xhtml+xml\"/>\n"
        ));
        spine.push_str(&format!("    <itemref idref=\"pg{num:04}\"/>\n"));
        nav.push_str(&format!(
            "      <li><a href=\"{page_href}\">第 {num} 页</a></li>\n"
        ));
    }

    let nav_xhtml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><meta charset="utf-8"/><title>目录</title></head>
<body><nav epub:type="toc" id="toc"><h1>目录</h1><ol>
{nav}</ol></nav></body></html>"#
    );
    super::write_zip_entry(
        &mut zip,
        "OEBPS/nav.xhtml",
        deflated,
        nav_xhtml.as_bytes(),
        "写入目录失败",
    )?;

    let effective_title = if title.trim().is_empty() {
        "漫画书"
    } else {
        title.trim()
    };
    let effective_author = if author.trim().is_empty() {
        "zpack"
    } else {
        author.trim()
    };
    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="bookid">urn:zpack:comic:1</dc:identifier>
    <dc:title>{}</dc:title>
    <dc:creator>{}</dc:creator>
    <dc:language>zh-CN</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
{manifest}  </manifest>
  <spine>
{spine}  </spine>
</package>"#,
        escape_xml(effective_title),
        escape_xml(effective_author)
    );
    super::write_zip_entry(
        &mut zip,
        "OEBPS/content.opf",
        deflated,
        opf.as_bytes(),
        "写入 OPF 失败",
    )?;

    zip.finish()
        .map_err(|err| format!("封装漫画 EPUB 失败: {err}"))?;
    staged.commit()
}

fn natural_path_cmp(left: &Path, right: &Path) -> Ordering {
    natural_str_cmp(&left.to_string_lossy(), &right.to_string_lossy())
}

/// 自然序比较字符串（使 `page_2.jpg < page_10.jpg`）
pub(crate) fn natural_str_cmp(left: &str, right: &str) -> Ordering {
    let mut lb = left.as_bytes();
    let mut rb = right.as_bytes();
    while !lb.is_empty() && !rb.is_empty() {
        if lb[0].is_ascii_digit() && rb[0].is_ascii_digit() {
            let l_end = lb
                .iter()
                .position(|b| !b.is_ascii_digit())
                .unwrap_or(lb.len());
            let r_end = rb
                .iter()
                .position(|b| !b.is_ascii_digit())
                .unwrap_or(rb.len());
            let l_trim = trim_leading_zeros(&lb[..l_end]);
            let r_trim = trim_leading_zeros(&rb[..r_end]);
            match l_trim.len().cmp(&r_trim.len()) {
                Ordering::Equal => match l_trim.cmp(r_trim) {
                    Ordering::Equal => {}
                    non_eq => return non_eq,
                },
                non_eq => return non_eq,
            }
            lb = &lb[l_end..];
            rb = &rb[r_end..];
        } else {
            let lc = lb[0].to_ascii_lowercase();
            let rc = rb[0].to_ascii_lowercase();
            if lc != rc {
                return lc.cmp(&rc);
            }
            lb = &lb[1..];
            rb = &rb[1..];
        }
    }
    lb.len().cmp(&rb.len())
}

fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_non_zero = digits
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(digits.len().saturating_sub(1));
    &digits[first_non_zero..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    #[test]
    fn converts_cbz_to_pdf_and_epub_and_back_to_cbz() {
        assert_eq!(natural_str_cmp("p2.jpg", "p10.jpg"), Ordering::Less);

        let dir = std::env::temp_dir().join(format!("zpack-comic-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pages_dir = dir.join("pages");
        std::fs::create_dir_all(&pages_dir).expect("mkdir");

        for page_num in [1u8, 2u8, 10u8] {
            let img = RgbaImage::from_pixel(32, 48, Rgba([page_num * 20, 100, 180, 255]));
            img.save_with_format(pages_dir.join(format!("p{page_num}.png")), ImageFormat::Png)
                .expect("save png");
        }

        let cbz_path = dir.join("issue.cbz");
        let pdf_path = dir.join("issue.pdf");
        let epub_path = dir.join("issue.epub");
        let back_cbz = dir.join("roundtrip.cbz");

        let c1 = convert_to_cbz(
            &pages_dir.to_string_lossy(),
            &cbz_path.to_string_lossy(),
            "",
        )
        .expect("dir -> cbz");
        assert_eq!(c1, 3);

        let c2 = convert_comic_archive(
            &cbz_path.to_string_lossy(),
            &pdf_path.to_string_lossy(),
            ".pdf",
            "测试漫画",
            "画师",
            &|_| {},
        )
        .expect("cbz -> pdf");
        assert_eq!(c2, 3);
        assert!(std::fs::metadata(&pdf_path).expect("pdf").len() > 200);

        let c3 = convert_comic_archive(
            &cbz_path.to_string_lossy(),
            &epub_path.to_string_lossy(),
            ".epub",
            "测试漫画",
            "画师",
            &|_| {},
        )
        .expect("cbz -> epub");
        assert_eq!(c3, 3);

        let c4 = convert_to_cbz(
            &epub_path.to_string_lossy(),
            &back_cbz.to_string_lossy(),
            ".epub",
        )
        .expect("epub -> cbz");
        assert_eq!(c4, 3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
