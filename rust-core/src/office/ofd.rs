//! 纯 Rust OFD（GB/T 33190 版式文档）转矢量 PDF 与文本提取引擎（零外部阅读器依赖）。
//!
//! 解析 ZIP 包内 `OFD.xml → Document.xml → TemplatePage / Pages / PublicRes / DocumentRes / Signatures`，
//! 将毫米坐标系的 `PathObject`（直线/二次与三次贝塞尔曲线/描边与填充色）、`ImageObject` / 签章透明 PNG 图层、
//! 以及 `TextObject`（支持 `DeltaX` / `DeltaY` 的 `g count step` 紧凑步进语法）1:1 映射为原生矢量 PDF 页面（可复制中文文本）。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, Write};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::ImageReader;
use lopdf::{Dictionary, Document as PdfDocument, Object, ObjectId, Stream};
use zip::ZipArchive;

use crate::contract::gopath;
use crate::contract::json::Json;

use super::staged::StagedOutput;
use super::xml_lite::{XmlNode, read_zip_entry_bytes, read_zip_xml};

/// 毫米转 PDF 点（72 / 25.4）
const MM_TO_PT: f64 = 72.0 / 25.4;

/// 缺省页面宽度（毫米，A4 竖向）
const DEFAULT_PAGE_WIDTH_MM: f64 = 210.0;

/// 缺省页面高度（毫米，A4 竖向）
const DEFAULT_PAGE_HEIGHT_MM: f64 = 297.0;

/// OFD 转换报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfdReport {
    pub input: String,
    pub output: String,
    pub target_format: String,
    pub page_count: usize,
    pub size_bytes: u64,
}

impl OfdReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("source_format", Json::str("ofd")),
            ("target_format", Json::str(self.target_format.clone())),
            ("page_count", Json::Int(self.page_count as i64)),
            (
                "size_bytes",
                Json::Int(i64::try_from(self.size_bytes).unwrap_or(i64::MAX)),
            ),
        ])
    }
}

#[derive(Clone, Copy)]
struct BoxMm {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone)]
struct StampPlacement {
    page_id: String,
    boundary: BoxMm,
    image_bytes: Vec<u8>,
}

#[derive(Clone)]
struct PlacedText {
    y_mm: f64,
    x_mm: f64,
    text: String,
}

/// 将 `.ofd` 文档转换为 `.pdf` 或 `.txt`
pub fn convert_ofd(input: &str, output: &str) -> Result<OfdReport, String> {
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }
    let out_ext = gopath::ext(output).trim_start_matches('.').to_ascii_lowercase();
    if !matches!(out_ext.as_str(), "pdf" | "txt") {
        return Err(format!(
            "OFD 转换目标扩展名须为 .pdf 或 .txt，收到: .{out_ext}"
        ));
    }

    let file = File::open(input).map_err(|err| format!("读取 OFD 失败: {err}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| format!("无法作为 OFD 包打开（{err}）"))?;

    if out_ext == "txt" {
        let (text, page_count) = render_ofd_to_text(&mut archive)?;
        let staged = StagedOutput::new(output);
        std::fs::write(staged.temp_path(), text.as_bytes())
            .map_err(|err| format!("写入文本失败: {err}"))?;
        staged.commit()?;
        let size_bytes = std::fs::metadata(output).map_or(0, |meta| meta.len());
        return Ok(OfdReport {
            input: input.to_string(),
            output: output.to_string(),
            target_format: "txt".to_string(),
            page_count,
            size_bytes,
        });
    }

    let (mut pdf_doc, page_count) = render_ofd_to_pdf_doc(&mut archive)?;
    crate::pdf::write::save_document(&mut pdf_doc, output)?;
    let size_bytes = std::fs::metadata(output).map_or(0, |meta| meta.len());
    Ok(OfdReport {
        input: input.to_string(),
        output: output.to_string(),
        target_format: "pdf".to_string(),
        page_count,
        size_bytes,
    })
}

fn join_ofd_path(base_dir: &str, rel_target: &str) -> String {
    let cleaned = rel_target.replace('\\', "/");
    if let Some(stripped) = cleaned.strip_prefix('/') {
        return normalize_zip_segments(stripped);
    }
    if base_dir.is_empty() {
        normalize_zip_segments(&cleaned)
    } else {
        normalize_zip_segments(&format!("{}/{}", base_dir.trim_end_matches('/'), cleaned))
    }
}

fn parent_ofd_dir(entry_path: &str) -> String {
    let normalized = entry_path.replace('\\', "/");
    match normalized.rsplit_once('/') {
        Some((dir, _)) => dir.to_string(),
        None => String::new(),
    }
}

fn normalize_zip_segments(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    parts.join("/")
}

struct ParsedOfdDoc {
    doc_dir: String,
    default_box: BoxMm,
    templates: HashMap<String, (BoxMm, XmlNode)>,
    media_paths: HashMap<String, String>,
    pages: Vec<(String, String)>,
    stamps: Vec<StampPlacement>,
}

fn load_ofd_structure<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Vec<ParsedOfdDoc>, String> {
    let ofd_xml = read_zip_xml(archive, "OFD.xml")?;
    let mut doc_bodies = Vec::new();
    ofd_xml.collect_descendants("DocBody", &mut doc_bodies);
    if doc_bodies.is_empty() {
        return Err("OFD.xml 中未找到 DocBody".to_string());
    }

    let mut parsed_docs = Vec::new();
    for body in doc_bodies {
        let Some(doc_root_node) = body.child("DocRoot") else {
            continue;
        };
        let doc_root_path = join_ofd_path("", doc_root_node.text_content().trim());
        let doc_dir = parent_ofd_dir(&doc_root_path);
        let doc_xml = read_zip_xml(archive, &doc_root_path)?;

        let mut default_box = BoxMm {
            x: 0.0,
            y: 0.0,
            w: DEFAULT_PAGE_WIDTH_MM,
            h: DEFAULT_PAGE_HEIGHT_MM,
        };
        let mut templates: HashMap<String, (BoxMm, XmlNode)> = HashMap::new();
        let mut media_paths: HashMap<String, String> = HashMap::new();

        if let Some(common) = doc_xml.child("CommonData") {
            if let Some(area) = common.child("PageArea")
                && let Some(phys) = area
                    .child("PhysicalBox")
                    .or_else(|| area.child("ApplicationBox"))
                && let Some(parsed_box) = parse_box_mm(&phys.text_content())
            {
                default_box = parsed_box;
            }
            for res_tag in ["PublicRes", "DocumentRes"] {
                for res_node in common.child_elements() {
                    if res_node.local_name.eq_ignore_ascii_case(res_tag) {
                        let res_path = join_ofd_path(&doc_dir, res_node.text_content().trim());
                        collect_multimedia_resources(archive, &res_path, &mut media_paths);
                    }
                }
            }
            for child in common.child_elements() {
                if child.local_name.eq_ignore_ascii_case("TemplatePage")
                    && let (Some(tpl_id), Some(base_loc)) =
                        (child.attr("ID"), child.attr("BaseLoc"))
                {
                    let tpl_path = join_ofd_path(&doc_dir, base_loc);
                    if let Ok(tpl_xml) = read_zip_xml(archive, &tpl_path) {
                        let tpl_box = extract_page_box(&tpl_xml).unwrap_or(default_box);
                        templates.insert(tpl_id.to_string(), (tpl_box, tpl_xml));
                    }
                }
            }
        }

        let mut pages = Vec::new();
        if let Some(pages_node) = doc_xml.child("Pages") {
            for page_entry in pages_node.child_elements() {
                if page_entry.local_name.eq_ignore_ascii_case("Page")
                    && let Some(base_loc) = page_entry.attr("BaseLoc")
                {
                    let page_id = page_entry.attr("ID").unwrap_or("").to_string();
                    let full_loc = join_ofd_path(&doc_dir, base_loc);
                    pages.push((page_id, full_loc));
                }
            }
        }

        let stamps = match body.child("Signatures") {
            Some(sig_node) => {
                let sigs_path = join_ofd_path("", sig_node.text_content().trim());
                collect_stamp_placements(archive, &sigs_path)
            }
            None => Vec::new(),
        };

        parsed_docs.push(ParsedOfdDoc {
            doc_dir,
            default_box,
            templates,
            media_paths,
            pages,
            stamps,
        });
    }

    Ok(parsed_docs)
}

fn collect_multimedia_resources<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    res_xml_path: &str,
    media_paths: &mut HashMap<String, String>,
) {
    let Ok(res_xml) = read_zip_xml(archive, res_xml_path) else {
        return;
    };
    let res_dir = parent_ofd_dir(res_xml_path);
    let base_loc = res_xml
        .attr("BaseLoc")
        .map(|loc| join_ofd_path(&res_dir, loc))
        .unwrap_or(res_dir);

    let mut media_nodes = Vec::new();
    res_xml.collect_descendants("MultiMedia", &mut media_nodes);
    for node in media_nodes {
        if let Some(res_id) = node.attr("ID")
            && let Some(media_file) = node.child("MediaFile")
        {
            let full_media = join_ofd_path(&base_loc, media_file.text_content().trim());
            media_paths.insert(res_id.to_string(), full_media);
        }
    }
}

fn collect_stamp_placements<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    signatures_xml_path: &str,
) -> Vec<StampPlacement> {
    let Ok(sigs_xml) = read_zip_xml(archive, signatures_xml_path) else {
        return Vec::new();
    };
    let sigs_dir = parent_ofd_dir(signatures_xml_path);
    let mut sig_nodes = Vec::new();
    sigs_xml.collect_descendants("Signature", &mut sig_nodes);

    let mut placements = Vec::new();
    for sig_entry in sig_nodes {
        let Some(base_loc) = sig_entry.attr("BaseLoc") else {
            continue;
        };
        let sig_xml_path = join_ofd_path(&sigs_dir, base_loc);
        let sig_dir = parent_ofd_dir(&sig_xml_path);
        let Ok(sig_xml) = read_zip_xml(archive, &sig_xml_path) else {
            continue;
        };

        let mut stamp_annots = Vec::new();
        sig_xml.collect_descendants("StampAnnot", &mut stamp_annots);
        if stamp_annots.is_empty() {
            continue;
        }

        let seal_bytes = sig_xml
            .child("SignedValue")
            .map(|sv| join_ofd_path(&sig_dir, sv.text_content().trim()))
            .and_then(|path| read_zip_entry_bytes(archive, &path).ok())
            .and_then(|raw| extract_embedded_raster_from_seal(&raw));

        let Some(img_bytes) = seal_bytes else {
            continue;
        };
        for annot in stamp_annots {
            if let (Some(page_ref), Some(bound_str)) =
                (annot.attr("PageRef"), annot.attr("Boundary"))
                && let Some(boundary) = parse_box_mm(bound_str)
            {
                placements.push(StampPlacement {
                    page_id: page_ref.to_string(),
                    boundary,
                    image_bytes: img_bytes.clone(),
                });
            }
        }
    }
    placements
}

/// 从电子签章二进制数据中安全定位内嵌的 PNG 或 JPEG 位图流
fn extract_embedded_raster_from_seal(raw: &[u8]) -> Option<Vec<u8>> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const PNG_IEND: &[u8; 8] = b"IEND\xAE\x42\x60\x82";
    if let Some(png_start) = find_subslice(raw, PNG_SIG)
        && let Some(iend_rel) = find_subslice(&raw[png_start..], PNG_IEND)
    {
        let end = png_start + iend_rel + PNG_IEND.len();
        return Some(raw[png_start..end].to_vec());
    }
    if let Some(jpg_start) = find_subslice(raw, &[0xFF, 0xD8, 0xFF])
        && let Some(eoi_rel) = rfind_subslice(&raw[jpg_start..], &[0xFF, 0xD9])
    {
        let end = jpg_start + eoi_rel + 2;
        return Some(raw[jpg_start..end].to_vec());
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|win| win == needle)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|win| win == needle)
}

fn extract_page_box(page_xml: &XmlNode) -> Option<BoxMm> {
    let area = page_xml.child("Area")?;
    let phys = area
        .child("PhysicalBox")
        .or_else(|| area.child("ApplicationBox"))?;
    parse_box_mm(&phys.text_content())
}

fn parse_box_mm(text: &str) -> Option<BoxMm> {
    let nums: Vec<f64> = text
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|tok| !tok.is_empty())
        .filter_map(|tok| tok.parse::<f64>().ok())
        .collect();
    if nums.len() >= 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        Some(BoxMm {
            x: nums[0],
            y: nums[1],
            w: nums[2],
            h: nums[3],
        })
    } else {
        None
    }
}

// ── 纯文本按坐标排序提取 ──

fn render_ofd_to_text<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<(String, usize), String> {
    let docs = load_ofd_structure(archive)?;
    let mut all_text = String::new();
    let mut total_pages = 0usize;

    for doc in &docs {
        for (_page_id, page_path) in &doc.pages {
            let Ok(page_xml) = read_zip_xml(archive, page_path) else {
                continue;
            };
            total_pages += 1;
            let mut items: Vec<PlacedText> = Vec::new();
            for tpl_ref in collect_template_ids(&page_xml) {
                if let Some((_, tpl_xml)) = doc.templates.get(&tpl_ref) {
                    collect_text_objects(tpl_xml, &mut items);
                }
            }
            collect_text_objects(&page_xml, &mut items);
            items.sort_by(|left, right| {
                let same_line = (left.y_mm - right.y_mm).abs() < 1.8;
                if same_line {
                    left.x_mm
                        .partial_cmp(&right.x_mm)
                        .unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    left.y_mm
                        .partial_cmp(&right.y_mm)
                        .unwrap_or(std::cmp::Ordering::Equal)
                }
            });

            if total_pages > 1 {
                all_text.push_str(&format!("\n--- 第 {total_pages} 页 ---\n"));
            }
            let mut prev_y: Option<f64> = None;
            for item in items {
                if let Some(py) = prev_y {
                    if (item.y_mm - py).abs() >= 1.8 {
                        all_text.push('\n');
                    } else {
                        all_text.push(' ');
                    }
                }
                all_text.push_str(item.text.trim());
                prev_y = Some(item.y_mm);
            }
            all_text.push('\n');
        }
    }
    if total_pages == 0 {
        return Err("OFD 文档中未找到有效页面".to_string());
    }
    Ok((all_text, total_pages))
}

fn collect_template_ids(page_xml: &XmlNode) -> Vec<String> {
    let mut ids = Vec::new();
    let mut tpl_nodes = Vec::new();
    page_xml.collect_descendants("Template", &mut tpl_nodes);
    for node in tpl_nodes {
        if let Some(id) = node.attr("TemplateID") {
            ids.push(id.to_string());
        }
    }
    ids
}

fn collect_text_objects(root: &XmlNode, out: &mut Vec<PlacedText>) {
    let mut text_objs = Vec::new();
    root.collect_descendants("TextObject", &mut text_objs);
    for obj in text_objs {
        let bound = obj
            .attr("Boundary")
            .and_then(parse_box_mm)
            .unwrap_or(BoxMm {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            });
        let mut codes = Vec::new();
        obj.collect_descendants("TextCode", &mut codes);
        for code in codes {
            let text = code.text_content();
            if text.trim().is_empty() {
                continue;
            }
            let dx = code
                .attr("X")
                .and_then(|val| val.parse::<f64>().ok())
                .unwrap_or(0.0);
            let dy = code
                .attr("Y")
                .and_then(|val| val.parse::<f64>().ok())
                .unwrap_or(0.0);
            out.push(PlacedText {
                x_mm: bound.x + dx,
                y_mm: bound.y + dy,
                text,
            });
        }
    }
}

// ── 原生矢量 PDF 合成 ──

fn render_ofd_to_pdf_doc<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<(PdfDocument, usize), String> {
    let docs = load_ofd_structure(archive)?;
    let mut pdf = PdfDocument::with_version("1.5");
    let pages_root_id = pdf.new_object_id();

    // 构建标准 Adobe-GB1 Type0 CID 字体（所有主流 PDF 阅读器无需嵌入 20MB 字库即可清晰渲染并复制中文与 ASCII）
    let cid_font_id = add_cjk_cid_font(&mut pdf);

    let mut page_object_ids: Vec<Object> = Vec::new();

    for doc in &docs {
        for (page_id, page_path) in &doc.pages {
            let Ok(page_xml) = read_zip_xml(archive, page_path) else {
                continue;
            };
            let page_box = extract_page_box(&page_xml).unwrap_or(doc.default_box);
            let page_w_pt = page_box.w * MM_TO_PT;
            let page_h_pt = page_box.h * MM_TO_PT;

            let mut ops = String::new();
            let mut xobject_dict = Dictionary::new();
            let mut img_counter = 0usize;

            // 1. 先绘制底层模板页（表格框线、固定栏目标题）
            for tpl_id in collect_template_ids(&page_xml) {
                if let Some((_, tpl_xml)) = doc.templates.get(&tpl_id) {
                    render_layer_tree(
                        archive,
                        &doc.doc_dir,
                        &doc.media_paths,
                        tpl_xml,
                        page_box.h,
                        &mut pdf,
                        &mut xobject_dict,
                        &mut img_counter,
                        &mut ops,
                    );
                }
            }

            // 2. 绘制正文页内容
            render_layer_tree(
                archive,
                &doc.doc_dir,
                &doc.media_paths,
                &page_xml,
                page_box.h,
                &mut pdf,
                &mut xobject_dict,
                &mut img_counter,
                &mut ops,
            );

            // 3. 叠加当前页电子印章
            for stamp in &doc.stamps {
                if !page_id.is_empty() && stamp.page_id == *page_id {
                    embed_image_at_box(
                        &stamp.image_bytes,
                        stamp.boundary,
                        None,
                        page_box.h,
                        &mut pdf,
                        &mut xobject_dict,
                        &mut img_counter,
                        &mut ops,
                    );
                }
            }

            let compressed_stream = zlib_compress(ops.as_bytes());
            let mut stream_dict = Dictionary::new();
            stream_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
            let content_id = pdf.add_object(Stream::new(stream_dict, compressed_stream));

            let mut font_dict = Dictionary::new();
            font_dict.set("F1", Object::Reference(cid_font_id));

            let mut resources = Dictionary::new();
            resources.set("Font", Object::Dictionary(font_dict));
            if !xobject_dict.is_empty() {
                resources.set("XObject", Object::Dictionary(xobject_dict));
            }

            let mut page_dict = Dictionary::new();
            page_dict.set("Type", Object::Name(b"Page".to_vec()));
            page_dict.set("Parent", Object::Reference(pages_root_id));
            page_dict.set(
                "MediaBox",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Real(page_w_pt),
                    Object::Real(page_h_pt),
                ]),
            );
            page_dict.set("Resources", Object::Dictionary(resources));
            page_dict.set("Contents", Object::Reference(content_id));

            let page_obj_id = pdf.add_object(page_dict);
            page_object_ids.push(Object::Reference(page_obj_id));
        }
    }

    if page_object_ids.is_empty() {
        return Err("OFD 文档中未找到可渲染的页面".to_string());
    }

    let page_count = page_object_ids.len();
    let mut pages_root = Dictionary::new();
    pages_root.set("Type", Object::Name(b"Pages".to_vec()));
    pages_root.set("Count", Object::Integer(page_count as i64));
    pages_root.set("Kids", Object::Array(page_object_ids));
    pdf.objects
        .insert(pages_root_id, Object::Dictionary(pages_root));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_root_id));
    let catalog_id = pdf.add_object(catalog);
    pdf.trailer.set("Root", Object::Reference(catalog_id));

    Ok((pdf, page_count))
}

fn add_cjk_cid_font(pdf: &mut PdfDocument) -> ObjectId {
    let mut cid_info = Dictionary::new();
    cid_info.set("Registry", Object::string_literal("Adobe"));
    cid_info.set("Ordering", Object::string_literal("GB1"));
    cid_info.set("Supplement", Object::Integer(5));

    let mut descriptor = Dictionary::new();
    descriptor.set("Type", Object::Name(b"FontDescriptor".to_vec()));
    descriptor.set("FontName", Object::Name(b"STSong-Light".to_vec()));
    descriptor.set("Flags", Object::Integer(4));
    descriptor.set(
        "FontBBox",
        Object::Array(vec![
            Object::Integer(-250),
            Object::Integer(-143),
            Object::Integer(1000),
            Object::Integer(859),
        ]),
    );
    descriptor.set("ItalicAngle", Object::Integer(0));
    descriptor.set("Ascent", Object::Integer(859));
    descriptor.set("Descent", Object::Integer(-141));
    descriptor.set("CapHeight", Object::Integer(859));
    descriptor.set("StemV", Object::Integer(80));
    let desc_id = pdf.add_object(descriptor);

    let mut descendant = Dictionary::new();
    descendant.set("Type", Object::Name(b"Font".to_vec()));
    descendant.set("Subtype", Object::Name(b"CIDFontType0".to_vec()));
    descendant.set("BaseFont", Object::Name(b"STSong-Light".to_vec()));
    descendant.set("CIDSystemInfo", Object::Dictionary(cid_info));
    descendant.set("FontDescriptor", Object::Reference(desc_id));
    descendant.set("DW", Object::Integer(1000));
    // ASCII 可打印区间 32..=126 采用半角字宽 500，避免英文数字过宽重叠
    descendant.set(
        "W",
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(95),
            Object::Integer(500),
        ]),
    );
    let desc_font_id = pdf.add_object(descendant);

    let mut type0 = Dictionary::new();
    type0.set("Type", Object::Name(b"Font".to_vec()));
    type0.set("Subtype", Object::Name(b"Type0".to_vec()));
    type0.set("BaseFont", Object::Name(b"STSong-Light".to_vec()));
    type0.set("Encoding", Object::Name(b"UniGB-UTF16-H".to_vec()));
    type0.set(
        "DescendantFonts",
        Object::Array(vec![Object::Reference(desc_font_id)]),
    );
    pdf.add_object(type0)
}

#[allow(clippy::too_many_arguments)]
fn render_layer_tree<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    _doc_dir: &str,
    media_paths: &HashMap<String, String>,
    node: &XmlNode,
    page_h_mm: f64,
    pdf: &mut PdfDocument,
    xobject_dict: &mut Dictionary,
    img_counter: &mut usize,
    ops: &mut String,
) {
    for child in node.child_elements() {
        let name = child.local_name.as_str();
        if name.eq_ignore_ascii_case("PathObject") {
            render_path_object(child, page_h_mm, ops);
        } else if name.eq_ignore_ascii_case("TextObject") {
            render_text_object(child, page_h_mm, ops);
        } else if name.eq_ignore_ascii_case("ImageObject") {
            if let (Some(res_id), Some(bound_str)) =
                (child.attr("ResourceID"), child.attr("Boundary"))
                && let Some(boundary) = parse_box_mm(bound_str)
                && let Some(media_entry) = media_paths.get(res_id)
                && let Ok(img_bytes) = read_zip_entry_bytes(archive, media_entry)
            {
                let ctm = child.attr("CTM").and_then(parse_ctm);
                embed_image_at_box(
                    &img_bytes,
                    boundary,
                    ctm,
                    page_h_mm,
                    pdf,
                    xobject_dict,
                    img_counter,
                    ops,
                );
            }
        } else {
            render_layer_tree(
                archive,
                _doc_dir,
                media_paths,
                child,
                page_h_mm,
                pdf,
                xobject_dict,
                img_counter,
                ops,
            );
        }
    }
}

fn parse_ctm(raw: &str) -> Option<[f64; 6]> {
    let vals: Vec<f64> = raw
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|tok| !tok.is_empty())
        .filter_map(|tok| tok.parse::<f64>().ok())
        .collect();
    if vals.len() >= 6 {
        Some([vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]])
    } else {
        None
    }
}

fn apply_ctm_mm(ctm: Option<[f64; 6]>, x: f64, y: f64) -> (f64, f64) {
    match ctm {
        Some([a, b, c, d, e, f]) => (a * x + c * y + e, b * x + d * y + f),
        None => (x, y),
    }
}

fn parse_rgb_color(parent: &XmlNode, child_tag: &str) -> Option<(f64, f64, f64)> {
    let color_node = parent.child(child_tag)?;
    let val = color_node.attr("Value")?;
    let parts: Vec<f64> = val
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|tok| !tok.is_empty())
        .filter_map(|tok| tok.parse::<f64>().ok())
        .collect();
    if parts.len() >= 3 {
        Some((
            (parts[0] / 255.0).clamp(0.0, 1.0),
            (parts[1] / 255.0).clamp(0.0, 1.0),
            (parts[2] / 255.0).clamp(0.0, 1.0),
        ))
    } else {
        None
    }
}

fn render_path_object(path_node: &XmlNode, page_h_mm: f64, ops: &mut String) {
    let Some(bound) = path_node.attr("Boundary").and_then(parse_box_mm) else {
        return;
    };
    let Some(abbr_node) = path_node.child("AbbreviatedData") else {
        return;
    };
    let data = abbr_node.text_content();
    if data.trim().is_empty() {
        return;
    }
    let ctm = path_node.attr("CTM").and_then(parse_ctm);
    let do_stroke = path_node
        .attr("Stroke")
        .map(|val| !val.eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let do_fill = path_node
        .attr("Fill")
        .is_some_and(|val| val.eq_ignore_ascii_case("true"));
    if !do_stroke && !do_fill {
        return;
    }

    let line_width_mm = path_node
        .attr("LineWidth")
        .and_then(|val| val.parse::<f64>().ok())
        .unwrap_or(0.353);
    let stroke_rgb = parse_rgb_color(path_node, "StrokeColor").unwrap_or((0.0, 0.0, 0.0));
    let fill_rgb = parse_rgb_color(path_node, "FillColor").unwrap_or((0.0, 0.0, 0.0));

    let to_pdf_pt = |local_x: f64, local_y: f64| -> (f64, f64) {
        let (tx, ty) = apply_ctm_mm(ctm, local_x, local_y);
        let page_x = (bound.x + tx) * MM_TO_PT;
        let page_y = (page_h_mm - (bound.y + ty)) * MM_TO_PT;
        (page_x, page_y)
    };

    let mut path_cmds = String::new();
    let tokens: Vec<&str> = data.split_whitespace().collect();
    let mut idx = 0usize;
    let mut cur_pt = (0.0f64, 0.0f64);
    let mut has_segment = false;

    while idx < tokens.len() {
        match tokens[idx] {
            "S" | "M" => {
                if let (Some(x), Some(y)) = (
                    tokens.get(idx + 1).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 2).and_then(|t| t.parse::<f64>().ok()),
                ) {
                    let (px, py) = to_pdf_pt(x, y);
                    cur_pt = (px, py);
                    path_cmds.push_str(&format!("{px:.2} {py:.2} m\n"));
                    idx += 3;
                } else {
                    idx += 1;
                }
            }
            "L" => {
                if let (Some(x), Some(y)) = (
                    tokens.get(idx + 1).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 2).and_then(|t| t.parse::<f64>().ok()),
                ) {
                    let (px, py) = to_pdf_pt(x, y);
                    cur_pt = (px, py);
                    path_cmds.push_str(&format!("{px:.2} {py:.2} l\n"));
                    has_segment = true;
                    idx += 3;
                } else {
                    idx += 1;
                }
            }
            "Q" => {
                if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                    tokens.get(idx + 1).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 2).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 3).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 4).and_then(|t| t.parse::<f64>().ok()),
                ) {
                    let (qx1, qy1) = to_pdf_pt(x1, y1);
                    let (qx2, qy2) = to_pdf_pt(x2, y2);
                    // 二次贝塞尔升阶为 PDF 三次贝塞尔
                    let c1x = cur_pt.0 + (2.0 / 3.0) * (qx1 - cur_pt.0);
                    let c1y = cur_pt.1 + (2.0 / 3.0) * (qy1 - cur_pt.1);
                    let c2x = qx2 + (2.0 / 3.0) * (qx1 - qx2);
                    let c2y = qy2 + (2.0 / 3.0) * (qy1 - qy2);
                    cur_pt = (qx2, qy2);
                    path_cmds.push_str(&format!(
                        "{c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {qx2:.2} {qy2:.2} c\n"
                    ));
                    has_segment = true;
                    idx += 5;
                } else {
                    idx += 1;
                }
            }
            "B" => {
                if let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x3), Some(y3)) = (
                    tokens.get(idx + 1).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 2).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 3).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 4).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 5).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 6).and_then(|t| t.parse::<f64>().ok()),
                ) {
                    let (p1x, p1y) = to_pdf_pt(x1, y1);
                    let (p2x, p2y) = to_pdf_pt(x2, y2);
                    let (p3x, p3y) = to_pdf_pt(x3, y3);
                    cur_pt = (p3x, p3y);
                    path_cmds.push_str(&format!(
                        "{p1x:.2} {p1y:.2} {p2x:.2} {p2y:.2} {p3x:.2} {p3y:.2} c\n"
                    ));
                    has_segment = true;
                    idx += 7;
                } else {
                    idx += 1;
                }
            }
            "A" => {
                // 圆弧指令：7 参数 rx ry angle large sweep ex ey，连接终点保证闭合路径完整
                if let (Some(ex), Some(ey)) = (
                    tokens.get(idx + 6).and_then(|t| t.parse::<f64>().ok()),
                    tokens.get(idx + 7).and_then(|t| t.parse::<f64>().ok()),
                ) {
                    let (px, py) = to_pdf_pt(ex, ey);
                    cur_pt = (px, py);
                    path_cmds.push_str(&format!("{px:.2} {py:.2} l\n"));
                    has_segment = true;
                    idx += 8;
                } else {
                    idx += 1;
                }
            }
            "C" => {
                path_cmds.push_str("h\n");
                idx += 1;
            }
            _ => {
                idx += 1;
            }
        }
    }

    if !has_segment {
        return;
    }

    ops.push_str("q\n");
    ops.push_str(&format!("{:.2} w\n", (line_width_mm * MM_TO_PT).max(0.25)));
    if do_stroke {
        ops.push_str(&format!(
            "{:.3} {:.3} {:.3} RG\n",
            stroke_rgb.0, stroke_rgb.1, stroke_rgb.2
        ));
    }
    if do_fill {
        ops.push_str(&format!(
            "{:.3} {:.3} {:.3} rg\n",
            fill_rgb.0, fill_rgb.1, fill_rgb.2
        ));
    }
    ops.push_str(&path_cmds);
    match (do_fill, do_stroke) {
        (true, true) => ops.push_str("B\n"),
        (true, false) => ops.push_str("f\n"),
        (false, true) => ops.push_str("S\n"),
        (false, false) => ops.push_str("n\n"),
    }
    ops.push_str("Q\n");
}

fn render_text_object(text_obj: &XmlNode, page_h_mm: f64, ops: &mut String) {
    let bound = text_obj
        .attr("Boundary")
        .and_then(parse_box_mm)
        .unwrap_or(BoxMm {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        });
    let ctm = text_obj.attr("CTM").and_then(parse_ctm);
    let size_mm = text_obj
        .attr("Size")
        .and_then(|val| val.parse::<f64>().ok())
        .unwrap_or(3.5);
    let ctm_scale_y = ctm.map_or(1.0, |mat| (mat[1].hypot(mat[3])).max(0.1));
    let font_size_pt = (size_mm * ctm_scale_y * MM_TO_PT).clamp(3.0, 200.0);
    let fill_rgb = parse_rgb_color(text_obj, "FillColor").unwrap_or((0.0, 0.0, 0.0));

    let mut codes = Vec::new();
    text_obj.collect_descendants("TextCode", &mut codes);
    if codes.is_empty() {
        return;
    }

    ops.push_str("q\n");
    ops.push_str(&format!(
        "{:.3} {:.3} {:.3} rg\n",
        fill_rgb.0, fill_rgb.1, fill_rgb.2
    ));

    for code in codes {
        let content = code.text_content();
        if content.is_empty() {
            continue;
        }
        let start_x = code
            .attr("X")
            .and_then(|val| val.parse::<f64>().ok())
            .unwrap_or(0.0);
        let start_y = code
            .attr("Y")
            .and_then(|val| val.parse::<f64>().ok())
            .unwrap_or(size_mm);

        let deltas_x = code.attr("DeltaX").map(expand_ofd_deltas).unwrap_or_default();
        let deltas_y = code.attr("DeltaY").map(expand_ofd_deltas).unwrap_or_default();

        if deltas_x.is_empty() && deltas_y.is_empty() {
            let (tx, ty) = apply_ctm_mm(ctm, start_x, start_y);
            let pdf_x = (bound.x + tx) * MM_TO_PT;
            let pdf_y = (page_h_mm - (bound.y + ty)) * MM_TO_PT;
            let hex = encode_utf16be_hex(&content);
            ops.push_str(&format!(
                "BT /F1 {font_size_pt:.2} Tf 1 0 0 1 {pdf_x:.2} {pdf_y:.2} Tm <{hex}> Tj ET\n"
            ));
        } else {
            let mut cur_x = start_x;
            let mut cur_y = start_y;
            for (char_idx, ch) in content.chars().enumerate() {
                if char_idx > 0 {
                    cur_x += deltas_x.get(char_idx - 1).copied().unwrap_or(0.0);
                    cur_y += deltas_y.get(char_idx - 1).copied().unwrap_or(0.0);
                }
                if ch.is_whitespace() {
                    continue;
                }
                let (tx, ty) = apply_ctm_mm(ctm, cur_x, cur_y);
                let pdf_x = (bound.x + tx) * MM_TO_PT;
                let pdf_y = (page_h_mm - (bound.y + ty)) * MM_TO_PT;
                let mut single = [0u8; 4];
                let hex = encode_utf16be_hex(ch.encode_utf8(&mut single));
                ops.push_str(&format!(
                    "BT /F1 {font_size_pt:.2} Tf 1 0 0 1 {pdf_x:.2} {pdf_y:.2} Tm <{hex}> Tj ET\n"
                ));
            }
        }
    }

    ops.push_str("Q\n");
}

/// 展开 OFD `DeltaX` / `DeltaY` 中的 `g <count> <value>` 重复简写语法
fn expand_ofd_deltas(raw: &str) -> Vec<f64> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let mut out = Vec::with_capacity(tokens.len());
    let mut idx = 0usize;
    while idx < tokens.len() {
        if tokens[idx].eq_ignore_ascii_case("g") {
            if let (Some(count), Some(val)) = (
                tokens.get(idx + 1).and_then(|t| t.parse::<usize>().ok()),
                tokens.get(idx + 2).and_then(|t| t.parse::<f64>().ok()),
            ) {
                for _ in 0..count.min(4096) {
                    out.push(val);
                }
                idx += 3;
                continue;
            }
        } else if let Ok(val) = tokens[idx].parse::<f64>() {
            out.push(val);
        }
        idx += 1;
    }
    out
}

fn encode_utf16be_hex(text: &str) -> String {
    let mut hex = String::with_capacity(text.len() * 4);
    for unit in text.encode_utf16() {
        let bytes = unit.to_be_bytes();
        hex.push_str(&format!("{:02X}{:02X}", bytes[0], bytes[1]));
    }
    hex
}

#[allow(clippy::too_many_arguments)]
fn embed_image_at_box(
    img_bytes: &[u8],
    boundary: BoxMm,
    _ctm: Option<[f64; 6]>,
    page_h_mm: f64,
    pdf: &mut PdfDocument,
    xobject_dict: &mut Dictionary,
    img_counter: &mut usize,
    ops: &mut String,
) {
    let Ok(reader) = ImageReader::new(std::io::Cursor::new(img_bytes)).with_guessed_format() else {
        return;
    };
    let Ok(decoded) = reader.decode() else {
        return;
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return;
    }

    let mut rgb_raw = Vec::with_capacity((width * height * 3) as usize);
    let mut alpha_raw = Vec::with_capacity((width * height) as usize);
    let mut has_transparency = false;
    for pixel in rgba.pixels() {
        rgb_raw.push(pixel[0]);
        rgb_raw.push(pixel[1]);
        rgb_raw.push(pixel[2]);
        alpha_raw.push(pixel[3]);
        if pixel[3] < 255 {
            has_transparency = true;
        }
    }

    let smask_ref = if has_transparency {
        let mut mask_dict = Dictionary::new();
        mask_dict.set("Type", Object::Name(b"XObject".to_vec()));
        mask_dict.set("Subtype", Object::Name(b"Image".to_vec()));
        mask_dict.set("Width", Object::Integer(i64::from(width)));
        mask_dict.set("Height", Object::Integer(i64::from(height)));
        mask_dict.set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
        mask_dict.set("BitsPerComponent", Object::Integer(8));
        mask_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
        Some(pdf.add_object(Stream::new(mask_dict, zlib_compress(&alpha_raw))))
    } else {
        None
    };

    let mut img_dict = Dictionary::new();
    img_dict.set("Type", Object::Name(b"XObject".to_vec()));
    img_dict.set("Subtype", Object::Name(b"Image".to_vec()));
    img_dict.set("Width", Object::Integer(i64::from(width)));
    img_dict.set("Height", Object::Integer(i64::from(height)));
    img_dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
    img_dict.set("BitsPerComponent", Object::Integer(8));
    img_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    if let Some(mask_id) = smask_ref {
        img_dict.set("SMask", Object::Reference(mask_id));
    }

    let img_obj_id = pdf.add_object(Stream::new(img_dict, zlib_compress(&rgb_raw)));
    *img_counter += 1;
    let xobj_name = format!("Im{}", *img_counter);
    xobject_dict.set(xobj_name.as_bytes(), Object::Reference(img_obj_id));

    let x_pt = boundary.x * MM_TO_PT;
    let y_pt = (page_h_mm - (boundary.y + boundary.h)) * MM_TO_PT;
    let w_pt = boundary.w * MM_TO_PT;
    let h_pt = boundary.h * MM_TO_PT;
    ops.push_str(&format!(
        "q {w_pt:.2} 0 0 {h_pt:.2} {x_pt:.2} {y_pt:.2} cm /{xobj_name} Do Q\n"
    ));
}

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    if encoder.write_all(data).is_ok()
        && let Ok(compressed) = encoder.finish()
    {
        return compressed;
    }
    data.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    #[test]
    fn converts_minimal_ofd_to_pdf_and_txt() {
        let dir = std::env::temp_dir().join(format!("zpack-ofd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let ofd_path = dir.join("sample.ofd");
        let pdf_path = dir.join("sample.pdf");
        let txt_path = dir.join("sample.txt");

        {
            let file = File::create(&ofd_path).expect("create ofd");
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zip.start_file("OFD.xml", opts).expect("ofd.xml");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:DocBody><ofd:DocRoot>Doc_0/Document.xml</ofd:DocRoot></ofd:DocBody>
</ofd:OFD>"#,
            )
            .expect("write ofd.xml");

            zip.start_file("Doc_0/Document.xml", opts).expect("doc.xml");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Document xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:CommonData>
    <ofd:PageArea><ofd:PhysicalBox>0 0 210 140</ofd:PhysicalBox></ofd:PageArea>
  </ofd:CommonData>
  <ofd:Pages><ofd:Page ID="1" BaseLoc="Pages/Page_0/Content.xml"/></ofd:Pages>
</ofd:Document>"#,
            )
            .expect("write doc.xml");

            zip.start_file("Doc_0/Pages/Page_0/Content.xml", opts)
                .expect("content.xml");
            zip.write_all(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Content><ofd:Layer ID="2">
    <ofd:PathObject ID="3" Boundary="10 20 190 100" LineWidth="0.4">
      <ofd:StrokeColor Value="180 40 40"/>
      <ofd:AbbreviatedData>M 0 0 L 190 0 L 190 100 L 0 100 C</ofd:AbbreviatedData>
    </ofd:PathObject>
    <ofd:TextObject ID="4" Boundary="20 30 120 10" Size="4.2">
      <ofd:TextCode X="0" Y="4" DeltaX="g 3 4.2">电子凭证</ofd:TextCode>
    </ofd:TextObject>
  </ofd:Layer></ofd:Content>
</ofd:Page>"#
                    .as_bytes(),
            )
            .expect("write content.xml");
            zip.finish().expect("finish ofd");
        }

        let pdf_rep =
            convert_ofd(&ofd_path.to_string_lossy(), &pdf_path.to_string_lossy()).expect("pdf");
        assert_eq!(pdf_rep.page_count, 1);
        assert!(pdf_rep.size_bytes > 100);

        let txt_rep =
            convert_ofd(&ofd_path.to_string_lossy(), &txt_path.to_string_lossy()).expect("txt");
        assert_eq!(txt_rep.page_count, 1);
        let txt = std::fs::read_to_string(&txt_path).expect("read txt");
        assert!(txt.contains("电子凭证"), "{txt}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
