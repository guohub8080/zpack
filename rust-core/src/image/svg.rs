//! 纯 Rust SVG / SVGZ 矢量光栅化与原生矢量 PDF 导出引擎（零外部依赖）。
//!
//! - 解压 `.svgz`（`flate2::read::GzDecoder`）或读取 `.svg` XML；
//! - 解析 `<svg viewBox width height>`、`<g transform>`、`<path d="M L H V C S Q T A Z">`、
//!   `<rect rx ry>`、`<circle>`、`<ellipse>`、`<line>`、`<polyline>`、`<polygon>`、
//!   `<linearGradient>` / `<radialGradient>`、CSS 类/内联 `style`、`fill-rule`（nonzero / evenodd）与描边展开；
//! - 4× 超采样抗锯齿扫描线光栅化为 `RgbaImage`（供 `PNG / JPG / WebP / ICO / ICNS / HEIC` 全链路复用），
//!   同时支持 `convert_svg_to_pdf` 直接写出原生可无损放大矢量 PDF。

use std::collections::HashMap;
use std::f64::consts::PI;
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::ZlibEncoder;
use image::{Rgba, RgbaImage};
use lopdf::{Dictionary, Document as PdfDocument, Object, Stream};

use crate::archive::EngineError;
use crate::office::xml_lite::{XmlNode, decode_xml_bytes, parse_xml};

use super::codec::MAX_DECODE_PIXELS;
use super::headers::ImageHeader;

/// SVG 未显式声明像素宽高时的默认光栅化基准边长
const DEFAULT_SVG_RASTER_SIZE: f64 = 512.0;

/// 曲线离散化平坦度阈值（像素平方）
const CURVE_FLATNESS_SQ: f64 = 0.20;

/// 2D 仿射变换矩阵 `[a, b, c, d, e, f]`：`x' = a*x + c*y + e`, `y' = b*x + d*y + f`
#[derive(Clone, Copy, Debug)]
struct Affine2D([f64; 6]);

impl Affine2D {
    const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn multiply(self, rhs: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = rhs.0;
        Self([
            a1 * a2 + c1 * b2,
            b1 * a2 + d1 * b2,
            a1 * c2 + c1 * d2,
            b1 * c2 + d1 * d2,
            a1 * e2 + c1 * f2 + e1,
            b1 * e2 + d1 * f2 + f1,
        ])
    }

    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    fn avg_scale(self) -> f64 {
        let sx = self.0[0].hypot(self.0[1]);
        let sy = self.0[2].hypot(self.0[3]);
        ((sx + sy) * 0.5).max(1e-6)
    }
}

#[derive(Clone, Copy, Debug)]
enum Paint {
    None,
    Solid([u8; 4]),
    GradientRef(usize),
}

#[derive(Clone, Debug)]
struct GradientStop {
    offset: f64,
    color: [u8; 4],
}

#[derive(Clone, Debug)]
enum GradientDef {
    Linear {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        object_bbox: bool,
        stops: Vec<GradientStop>,
    },
    Radial {
        cx: f64,
        cy: f64,
        r: f64,
        object_bbox: bool,
        stops: Vec<GradientStop>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Debug)]
struct InheritedStyle {
    fill: Paint,
    stroke: Paint,
    stroke_width: f64,
    fill_opacity: f64,
    stroke_opacity: f64,
    opacity: f64,
    fill_rule: FillRule,
    current_color: [u8; 4],
}

impl Default for InheritedStyle {
    fn default() -> Self {
        Self {
            fill: Paint::Solid([0, 0, 0, 255]),
            stroke: Paint::None,
            stroke_width: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            opacity: 1.0,
            fill_rule: FillRule::NonZero,
            current_color: [0, 0, 0, 255],
        }
    }
}

#[derive(Clone, Debug)]
enum PathVerb {
    MoveTo(f64, f64),
    LineTo(f64, f64),
    CubicTo(f64, f64, f64, f64, f64, f64),
    Close,
}

struct DrawCommand {
    verbs: Vec<PathVerb>,
    transform: Affine2D,
    style: InheritedStyle,
}

struct ParsedSvgScene {
    canvas_w: u32,
    canvas_h: u32,
    root_transform: Affine2D,
    gradients: Vec<GradientDef>,
    commands: Vec<DrawCommand>,
}

/// 判断字节前缀与扩展名是否为 SVG / SVGZ
pub(crate) fn looks_like_svg(head: &[u8], path: &str) -> bool {
    let ext = crate::contract::gopath::ext(path).to_ascii_lowercase();
    if ext == ".svg" || ext == ".svgz" {
        return true;
    }
    let trimmed = String::from_utf8_lossy(head);
    let clean = trimmed.trim_start_matches('\u{feff}').trim_start();
    clean.starts_with("<svg") || (clean.starts_with("<?xml") && clean.contains("<svg"))
}

pub(crate) fn read_svg_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    let xml = unpack_svg_xml(bytes)?;
    let root = parse_xml(&xml)?;
    let (w, h, _) = compute_svg_viewport(&root);
    Ok(ImageHeader {
        width: w,
        height: h,
        color_model: "nrgba",
        orientation: 0,
    })
}

pub(crate) fn decode_svg(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let scene = parse_svg_scene(bytes).map_err(EngineError::Message)?;
    if (scene.canvas_w as usize).saturating_mul(scene.canvas_h as usize) > MAX_DECODE_PIXELS {
        return Err(EngineError::Message("SVG 画布尺寸超出内存安全上限".to_string()));
    }
    Ok(rasterize_scene(&scene))
}

/// 将 `.svg / .svgz` 直接导出为原生矢量 `.pdf`（曲线与填充原样保留，无损缩放）
pub fn convert_svg_to_pdf(input: &str, output: &str) -> Result<(u32, u32, u64), EngineError> {
    let raw = crate::contract::gopath::read_file(input).map_err(EngineError::Message)?;
    let scene = parse_svg_scene(&raw).map_err(EngineError::Message)?;
    let w_pt = f64::from(scene.canvas_w) * 0.75;
    let h_pt = f64::from(scene.canvas_h) * 0.75;

    let mut ops = String::new();
    for cmd in &scene.commands {
        let combined = scene.root_transform.multiply(cmd.transform);
        let to_pdf = |x: f64, y: f64| -> (f64, f64) {
            let (cx, cy) = combined.apply(x, y);
            (cx * 0.75, h_pt - cy * 0.75)
        };

        let fill_rgba = resolve_solid_paint(cmd.style.fill, &scene.gradients);
        let stroke_rgba = resolve_solid_paint(cmd.style.stroke, &scene.gradients);
        if fill_rgba.is_none() && stroke_rgba.is_none() {
            continue;
        }

        let mut path_str = String::new();
        let mut has_seg = false;
        for verb in &cmd.verbs {
            match *verb {
                PathVerb::MoveTo(x, y) => {
                    let (px, py) = to_pdf(x, y);
                    path_str.push_str(&format!("{px:.2} {py:.2} m\n"));
                }
                PathVerb::LineTo(x, y) => {
                    let (px, py) = to_pdf(x, y);
                    path_str.push_str(&format!("{px:.2} {py:.2} l\n"));
                    has_seg = true;
                }
                PathVerb::CubicTo(x1, y1, x2, y2, x, y) => {
                    let (p1x, p1y) = to_pdf(x1, y1);
                    let (p2x, p2y) = to_pdf(x2, y2);
                    let (px, py) = to_pdf(x, y);
                    path_str.push_str(&format!(
                        "{p1x:.2} {p1y:.2} {p2x:.2} {p2y:.2} {px:.2} {py:.2} c\n"
                    ));
                    has_seg = true;
                }
                PathVerb::Close => path_str.push_str("h\n"),
            }
        }
        if !has_seg {
            continue;
        }

        ops.push_str("q\n");
        if let Some([r, g, b, _]) = fill_rgba {
            ops.push_str(&format!(
                "{:.3} {:.3} {:.3} rg\n",
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0
            ));
        }
        if let Some([r, g, b, _]) = stroke_rgba {
            let sw = (cmd.style.stroke_width * combined.avg_scale() * 0.75).max(0.2);
            ops.push_str(&format!(
                "{sw:.2} w {:.3} {:.3} {:.3} RG\n",
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0
            ));
        }
        ops.push_str(&path_str);
        let even_odd = cmd.style.fill_rule == FillRule::EvenOdd;
        match (fill_rgba.is_some(), stroke_rgba.is_some(), even_odd) {
            (true, true, false) => ops.push_str("B\n"),
            (true, true, true) => ops.push_str("B*\n"),
            (true, false, false) => ops.push_str("f\n"),
            (true, false, true) => ops.push_str("f*\n"),
            (false, true, _) => ops.push_str("S\n"),
            (false, false, _) => ops.push_str("n\n"),
        }
        ops.push_str("Q\n");
    }

    let mut pdf = PdfDocument::with_version("1.5");
    let pages_id = pdf.new_object_id();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(ops.as_bytes());
    let stream_bytes = encoder.finish().unwrap_or_else(|_| ops.into_bytes());
    let mut s_dict = Dictionary::new();
    s_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    let content_id = pdf.add_object(Stream::new(s_dict, stream_bytes));

    let mut page_dict = Dictionary::new();
    page_dict.set("Type", Object::Name(b"Page".to_vec()));
    page_dict.set("Parent", Object::Reference(pages_id));
    page_dict.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(w_pt),
            Object::Real(h_pt),
        ]),
    );
    page_dict.set("Resources", Object::Dictionary(Dictionary::new()));
    page_dict.set("Contents", Object::Reference(content_id));
    let page_id = pdf.add_object(page_dict);

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Count", Object::Integer(1));
    pages_dict.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pdf.objects.insert(pages_id, Object::Dictionary(pages_dict));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let cat_id = pdf.add_object(catalog);
    pdf.trailer.set("Root", Object::Reference(cat_id));

    crate::pdf::write::save_document(&mut pdf, output).map_err(EngineError::Message)?;
    let size = std::fs::metadata(output).map_or(0, |m| m.len());
    Ok((scene.canvas_w, scene.canvas_h, size))
}

fn resolve_solid_paint(paint: Paint, gradients: &[GradientDef]) -> Option<[u8; 4]> {
    match paint {
        Paint::None => None,
        Paint::Solid(c) => (c[3] > 0).then_some(c),
        Paint::GradientRef(idx) => gradients.get(idx).and_then(|grad| match grad {
            GradientDef::Linear { stops, .. } | GradientDef::Radial { stops, .. } => {
                stops.first().map(|s| s.color)
            }
        }),
    }
}

fn unpack_svg_xml(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(&[0x1F, 0x8B]) {
        let decoder = GzDecoder::new(bytes);
        let mut unpacked = Vec::new();
        decoder
            .take(64 * 1024 * 1024)
            .read_to_end(&mut unpacked)
            .map_err(|err| format!("解压 SVGZ 失败: {err}"))?;
        Ok(decode_xml_bytes(&unpacked))
    } else {
        Ok(decode_xml_bytes(bytes))
    }
}

fn parse_svg_scene(bytes: &[u8]) -> Result<ParsedSvgScene, String> {
    let xml = unpack_svg_xml(bytes)?;
    let root = parse_xml(&xml)?;
    if !root.local_name.eq_ignore_ascii_case("svg") {
        return Err("XML 根元素不是 <svg>".to_string());
    }
    let (canvas_w, canvas_h, root_transform) = compute_svg_viewport(&root);

    let mut css_classes: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut style_nodes = Vec::new();
    root.collect_descendants("style", &mut style_nodes);
    for st in style_nodes {
        parse_css_stylesheet(&st.text_content(), &mut css_classes);
    }

    let mut gradients: Vec<GradientDef> = Vec::new();
    let mut gradient_ids: HashMap<String, usize> = HashMap::new();
    collect_gradients(&root, &mut gradients, &mut gradient_ids);

    let mut commands = Vec::new();
    let root_style = apply_node_style(
        &root,
        InheritedStyle::default(),
        &css_classes,
        &gradient_ids,
    );
    walk_svg_nodes(
        &root,
        Affine2D::IDENTITY,
        root_style,
        &css_classes,
        &gradient_ids,
        &mut commands,
    );

    Ok(ParsedSvgScene {
        canvas_w,
        canvas_h,
        root_transform,
        gradients,
        commands,
    })
}

fn compute_svg_viewport(root: &XmlNode) -> (u32, u32, Affine2D) {
    let view_box = root.attr("viewBox").and_then(parse_view_box);
    let attr_w = root.attr("width").and_then(parse_svg_length_px);
    let attr_h = root.attr("height").and_then(parse_svg_length_px);

    let (mut out_w, mut out_h) = match (attr_w, attr_h, view_box) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((_, _, vw, vh))) if vw > 0.0 => (w, w * (vh / vw)),
        (None, Some(h), Some((_, _, vw, vh))) if vh > 0.0 => (h * (vw / vh), h),
        (None, None, Some((_, _, vw, vh))) => {
            // 若 viewBox 过小（如 24x24 图标），自动等比放大到清晰光栅分辨率 512px
            let max_dim = vw.max(vh);
            if max_dim > 0.0 && max_dim < 128.0 {
                let scale = DEFAULT_SVG_RASTER_SIZE / max_dim;
                (vw * scale, vh * scale)
            } else {
                (vw, vh)
            }
        }
        _ => (DEFAULT_SVG_RASTER_SIZE, DEFAULT_SVG_RASTER_SIZE),
    };

    out_w = out_w.clamp(1.0, 8192.0);
    out_h = out_h.clamp(1.0, 8192.0);
    let canvas_w = (out_w.round() as u32).max(1);
    let canvas_h = (out_h.round() as u32).max(1);

    let root_transform = if let Some((vx, vy, vw, vh)) = view_box
        && vw > 0.0
        && vh > 0.0
    {
        let scale = (f64::from(canvas_w) / vw).min(f64::from(canvas_h) / vh);
        let dx = (f64::from(canvas_w) - vw * scale) * 0.5 - vx * scale;
        let dy = (f64::from(canvas_h) - vh * scale) * 0.5 - vy * scale;
        Affine2D([scale, 0.0, 0.0, scale, dx, dy])
    } else {
        Affine2D::IDENTITY
    };

    (canvas_w, canvas_h, root_transform)
}

fn parse_view_box(raw: &str) -> Option<(f64, f64, f64, f64)> {
    let nums: Vec<f64> = raw
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    if nums.len() >= 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

fn parse_svg_length_px(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.ends_with('%') {
        return None;
    }
    let (num_part, factor) = if let Some(s) = trimmed.strip_suffix("px") {
        (s, 1.0)
    } else if let Some(s) = trimmed.strip_suffix("pt") {
        (s, 96.0 / 72.0)
    } else if let Some(s) = trimmed.strip_suffix("mm") {
        (s, 96.0 / 25.4)
    } else if let Some(s) = trimmed.strip_suffix("cm") {
        (s, 96.0 / 2.54)
    } else if let Some(s) = trimmed.strip_suffix("in") {
        (s, 96.0)
    } else {
        (trimmed, 1.0)
    };
    num_part
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| *v > 0.0 && v.is_finite())
        .map(|v| v * factor)
}

fn parse_css_stylesheet(css: &str, map: &mut HashMap<String, Vec<(String, String)>>) {
    for block in css.split('}') {
        let Some((selectors, body)) = block.split_once('{') else {
            continue;
        };
        let props = parse_inline_style(body);
        if props.is_empty() {
            continue;
        }
        for sel in selectors.split(',') {
            let key = sel.trim();
            if !key.is_empty() {
                map.entry(key.to_string())
                    .or_default()
                    .extend(props.iter().cloned());
            }
        }
    }
}

fn parse_inline_style(style_str: &str) -> Vec<(String, String)> {
    let mut props = Vec::new();
    for decl in style_str.split(';') {
        if let Some((k, v)) = decl.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_end_matches("!important").trim().to_string();
            if !key.is_empty() && !val.is_empty() {
                props.push((key, val));
            }
        }
    }
    props
}

fn collect_gradients(
    node: &XmlNode,
    gradients: &mut Vec<GradientDef>,
    ids: &mut HashMap<String, usize>,
) {
    for child in node.child_elements() {
        let tag = child.local_name.as_str();
        if tag.eq_ignore_ascii_case("linearGradient") {
            if let Some(id) = child.attr("id") {
                let stops = parse_gradient_stops(child);
                let object_bbox = child
                    .attr("gradientUnits")
                    .map(|u| u != "userSpaceOnUse")
                    .unwrap_or(true);
                let x1 = parse_coord_or_pct(child.attr("x1"), 0.0);
                let y1 = parse_coord_or_pct(child.attr("y1"), 0.0);
                let x2 = parse_coord_or_pct(child.attr("x2"), 1.0);
                let y2 = parse_coord_or_pct(child.attr("y2"), 0.0);
                let idx = gradients.len();
                gradients.push(GradientDef::Linear {
                    x1,
                    y1,
                    x2,
                    y2,
                    object_bbox,
                    stops,
                });
                ids.insert(id.to_string(), idx);
            }
        } else if tag.eq_ignore_ascii_case("radialGradient") {
            if let Some(id) = child.attr("id") {
                let stops = parse_gradient_stops(child);
                let object_bbox = child
                    .attr("gradientUnits")
                    .map(|u| u != "userSpaceOnUse")
                    .unwrap_or(true);
                let cx = parse_coord_or_pct(child.attr("cx"), 0.5);
                let cy = parse_coord_or_pct(child.attr("cy"), 0.5);
                let r = parse_coord_or_pct(child.attr("r"), 0.5).max(1e-4);
                let idx = gradients.len();
                gradients.push(GradientDef::Radial {
                    cx,
                    cy,
                    r,
                    object_bbox,
                    stops,
                });
                ids.insert(id.to_string(), idx);
            }
        } else {
            collect_gradients(child, gradients, ids);
        }
    }
}

fn parse_coord_or_pct(raw: Option<&str>, default_val: f64) -> f64 {
    let Some(text) = raw.map(str::trim) else {
        return default_val;
    };
    if let Some(pct) = text.strip_suffix('%') {
        pct.trim()
            .parse::<f64>()
            .ok()
            .map_or(default_val, |v| v / 100.0)
    } else {
        text.parse::<f64>().unwrap_or(default_val)
    }
}

fn parse_gradient_stops(grad_node: &XmlNode) -> Vec<GradientStop> {
    let mut stops = Vec::new();
    for stop in grad_node.child_elements() {
        if !stop.local_name.eq_ignore_ascii_case("stop") {
            continue;
        }
        let offset = parse_coord_or_pct(stop.attr("offset"), 0.0).clamp(0.0, 1.0);
        let mut color_str = stop.attr("stop-color").map(str::to_string);
        let mut opacity = stop
            .attr("stop-opacity")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);
        if let Some(inline) = stop.attr("style") {
            for (k, v) in parse_inline_style(inline) {
                if k == "stop-color" {
                    color_str = Some(v);
                } else if k == "stop-opacity"
                    && let Ok(op) = v.parse::<f64>()
                {
                    opacity = op;
                }
            }
        }
        let mut rgba = color_str
            .as_deref()
            .and_then(|s| parse_svg_color(s, [0, 0, 0, 255]))
            .unwrap_or([0, 0, 0, 255]);
        rgba[3] = ((f64::from(rgba[3]) * opacity.clamp(0.0, 1.0)).round()) as u8;
        stops.push(GradientStop {
            offset,
            color: rgba,
        });
    }
    stops.sort_by(|a, b| a.offset.partial_cmp(&b.offset).unwrap_or(std::cmp::Ordering::Equal));
    stops
}

fn walk_svg_nodes(
    parent: &XmlNode,
    parent_transform: Affine2D,
    parent_style: InheritedStyle,
    css_classes: &HashMap<String, Vec<(String, String)>>,
    gradient_ids: &HashMap<String, usize>,
    commands: &mut Vec<DrawCommand>,
) {
    for node in parent.child_elements() {
        let tag = node.local_name.as_str();
        if matches!(
            tag.to_ascii_lowercase().as_str(),
            "defs" | "style" | "metadata" | "title" | "desc" | "clippath" | "mask"
        ) {
            continue;
        }
        if node.attr("display").is_some_and(|v| v.eq_ignore_ascii_case("none")) {
            continue;
        }

        let local_tf = node
            .attr("transform")
            .map(parse_svg_transform)
            .unwrap_or(Affine2D::IDENTITY);
        let transform = parent_transform.multiply(local_tf);
        let style = apply_node_style(node, parent_style.clone(), css_classes, gradient_ids);

        if tag.eq_ignore_ascii_case("g") || tag.eq_ignore_ascii_case("svg") || tag.eq_ignore_ascii_case("a") {
            walk_svg_nodes(node, transform, style, css_classes, gradient_ids, commands);
            continue;
        }

        if let Some(verbs) = shape_to_path_verbs(node)
            && !verbs.is_empty()
        {
            commands.push(DrawCommand {
                verbs,
                transform,
                style,
            });
        }
    }
}

fn apply_node_style(
    node: &XmlNode,
    mut style: InheritedStyle,
    css_classes: &HashMap<String, Vec<(String, String)>>,
    gradient_ids: &HashMap<String, usize>,
) -> InheritedStyle {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(tag_rules) = css_classes.get(&node.local_name) {
        pairs.extend(tag_rules.iter().cloned());
    }
    if let Some(class_attr) = node.attr("class") {
        for cls in class_attr.split_whitespace() {
            if let Some(rules) = css_classes.get(&format!(".{cls}")) {
                pairs.extend(rules.iter().cloned());
            }
        }
    }
    if let Some(id_attr) = node.attr("id")
        && let Some(rules) = css_classes.get(&format!("#{id_attr}"))
    {
        pairs.extend(rules.iter().cloned());
    }
    for attr_key in [
        "color",
        "fill",
        "stroke",
        "stroke-width",
        "fill-opacity",
        "stroke-opacity",
        "opacity",
        "fill-rule",
    ] {
        if let Some(val) = node.attr(attr_key) {
            pairs.push((attr_key.to_string(), val.to_string()));
        }
    }
    if let Some(inline) = node.attr("style") {
        pairs.extend(parse_inline_style(inline));
    }

    for (key, val) in pairs {
        match key.as_str() {
            "color" => {
                if let Some(c) = parse_svg_color(&val, style.current_color) {
                    style.current_color = c;
                }
            }
            "fill" => {
                style.fill = parse_paint(&val, style.current_color, gradient_ids);
            }
            "stroke" => {
                style.stroke = parse_paint(&val, style.current_color, gradient_ids);
            }
            "stroke-width" => {
                if let Some(w) = parse_svg_length_px(&val) {
                    style.stroke_width = w;
                } else if val.trim() == "0" {
                    style.stroke_width = 0.0;
                }
            }
            "fill-opacity" => {
                if let Ok(op) = val.parse::<f64>() {
                    style.fill_opacity = op.clamp(0.0, 1.0);
                }
            }
            "stroke-opacity" => {
                if let Ok(op) = val.parse::<f64>() {
                    style.stroke_opacity = op.clamp(0.0, 1.0);
                }
            }
            "opacity" => {
                // 元素级 opacity 是累乘的
                if let Ok(op) = val.parse::<f64>() {
                    style.opacity = (style.opacity * op.clamp(0.0, 1.0)).clamp(0.0, 1.0);
                }
            }
            "fill-rule" => {
                if val.eq_ignore_ascii_case("evenodd") {
                    style.fill_rule = FillRule::EvenOdd;
                } else if val.eq_ignore_ascii_case("nonzero") {
                    style.fill_rule = FillRule::NonZero;
                }
            }
            _ => {}
        }
    }
    style
}

fn parse_paint(
    raw: &str,
    current_color: [u8; 4],
    gradient_ids: &HashMap<String, usize>,
) -> Paint {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("transparent") {
        return Paint::None;
    }
    if let Some(inner) = trimmed.strip_prefix("url(").and_then(|s| s.strip_suffix(')')) {
        let id = inner.trim().trim_matches(|c| c == '"' || c == '\'').trim_start_matches('#');
        if let Some(&idx) = gradient_ids.get(id) {
            return Paint::GradientRef(idx);
        }
    }
    match parse_svg_color(trimmed, current_color) {
        Some(c) => Paint::Solid(c),
        None => Paint::None,
    }
}

fn parse_svg_color(raw: &str, current_color: [u8; 4]) -> Option<[u8; 4]> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("currentColor") {
        return Some(current_color);
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some([r, g, b, 255])
            }
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                Some([r, g, b, a])
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some([r, g, b, 255])
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some([r, g, b, a])
            }
            _ => None,
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).collect();
        if parts.len() >= 3 {
            let parse_chan = |s: &str| -> u8 {
                if let Some(pct) = s.strip_suffix('%') {
                    ((pct.parse::<f64>().unwrap_or(0.0) * 2.55).round()).clamp(0.0, 255.0) as u8
                } else {
                    (s.parse::<f64>().unwrap_or(0.0).round()).clamp(0.0, 255.0) as u8
                }
            };
            let r = parse_chan(parts[0]);
            let g = parse_chan(parts[1]);
            let b = parse_chan(parts[2]);
            let a = parts.get(3).map_or(255u8, |s| {
                if let Some(pct) = s.strip_suffix('%') {
                    ((pct.parse::<f64>().unwrap_or(100.0) * 2.55).round()).clamp(0.0, 255.0) as u8
                } else {
                    let fv = s.parse::<f64>().unwrap_or(1.0);
                    if fv <= 1.0 {
                        (fv * 255.0).round().clamp(0.0, 255.0) as u8
                    } else {
                        fv.round().clamp(0.0, 255.0) as u8
                    }
                }
            });
            return Some([r, g, b, a]);
        }
    }

    match lower.as_str() {
        "black" => Some([0, 0, 0, 255]),
        "white" => Some([255, 255, 255, 255]),
        "red" => Some([255, 0, 0, 255]),
        "green" => Some([0, 128, 0, 255]),
        "lime" => Some([0, 255, 0, 255]),
        "blue" => Some([0, 0, 255, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "cyan" | "aqua" => Some([0, 255, 255, 255]),
        "magenta" | "fuchsia" => Some([255, 0, 255, 255]),
        "gray" | "grey" => Some([128, 128, 128, 255]),
        "darkgray" | "darkgrey" => Some([169, 169, 169, 255]),
        "lightgray" | "lightgrey" => Some([211, 211, 211, 255]),
        "silver" => Some([192, 192, 192, 255]),
        "orange" => Some([255, 165, 0, 255]),
        "purple" => Some([128, 0, 128, 255]),
        "navy" => Some([0, 0, 128, 255]),
        "teal" => Some([0, 128, 128, 255]),
        "maroon" => Some([128, 0, 0, 255]),
        "olive" => Some([128, 128, 0, 255]),
        "coral" => Some([255, 127, 80, 255]),
        "gold" => Some([255, 215, 0, 255]),
        "indigo" => Some([75, 0, 130, 255]),
        "pink" => Some([255, 192, 203, 255]),
        "skyblue" => Some([135, 206, 235, 255]),
        "steelblue" => Some([70, 130, 180, 255]),
        "royalblue" => Some([65, 105, 225, 255]),
        "tomato" => Some([255, 99, 71, 255]),
        _ => None,
    }
}

fn parse_svg_transform(raw: &str) -> Affine2D {
    let mut current = Affine2D::IDENTITY;
    let mut rest = raw.trim();
    while let Some(open_idx) = rest.find('(') {
        let fn_name = rest[..open_idx].trim().to_ascii_lowercase();
        let after_open = &rest[open_idx + 1..];
        let Some(close_idx) = after_open.find(')') else {
            break;
        };
        let args = parse_float_list(&after_open[..close_idx]);
        let next_tf = match fn_name.as_str() {
            "translate" => {
                let tx = args.first().copied().unwrap_or(0.0);
                let ty = args.get(1).copied().unwrap_or(0.0);
                Affine2D([1.0, 0.0, 0.0, 1.0, tx, ty])
            }
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                Affine2D([sx, 0.0, 0.0, sy, 0.0, 0.0])
            }
            "rotate" => {
                let deg = args.first().copied().unwrap_or(0.0);
                let rad = deg * PI / 180.0;
                let (sin_a, cos_a) = rad.sin_cos();
                let rot = Affine2D([cos_a, sin_a, -sin_a, cos_a, 0.0, 0.0]);
                if args.len() >= 3 {
                    let cx = args[1];
                    let cy = args[2];
                    Affine2D([1.0, 0.0, 0.0, 1.0, cx, cy])
                        .multiply(rot)
                        .multiply(Affine2D([1.0, 0.0, 0.0, 1.0, -cx, -cy]))
                } else {
                    rot
                }
            }
            "matrix" if args.len() >= 6 => {
                Affine2D([args[0], args[1], args[2], args[3], args[4], args[5]])
            }
            "skewx" => {
                let t = (args.first().copied().unwrap_or(0.0) * PI / 180.0).tan();
                Affine2D([1.0, 0.0, t, 1.0, 0.0, 0.0])
            }
            "skewy" => {
                let t = (args.first().copied().unwrap_or(0.0) * PI / 180.0).tan();
                Affine2D([1.0, t, 0.0, 1.0, 0.0, 0.0])
            }
            _ => Affine2D::IDENTITY,
        };
        current = current.multiply(next_tf);
        rest = after_open[close_idx + 1..].trim();
    }
    current
}

// ── 基本图形与 `<path d="...">` 解析 ──

fn shape_to_path_verbs(node: &XmlNode) -> Option<Vec<PathVerb>> {
    match node.local_name.to_ascii_lowercase().as_str() {
        "path" => node.attr("d").map(parse_path_data),
        "rect" => {
            let x = node.attr("x").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let y = node.attr("y").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let w = node.attr("width").and_then(parse_svg_length_px)?;
            let h = node.attr("height").and_then(parse_svg_length_px)?;
            let rx_opt = node.attr("rx").and_then(parse_svg_length_px);
            let ry_opt = node.attr("ry").and_then(parse_svg_length_px);
            let mut rx = rx_opt.or(ry_opt).unwrap_or(0.0).min(w * 0.5);
            let mut ry = ry_opt.or(rx_opt).unwrap_or(0.0).min(h * 0.5);
            if rx <= 0.0 || ry <= 0.0 {
                rx = 0.0;
                ry = 0.0;
            }
            if rx == 0.0 {
                Some(vec![
                    PathVerb::MoveTo(x, y),
                    PathVerb::LineTo(x + w, y),
                    PathVerb::LineTo(x + w, y + h),
                    PathVerb::LineTo(x, y + h),
                    PathVerb::Close,
                ])
            } else {
                const KAPPA: f64 = 0.5522847498;
                let kx = rx * KAPPA;
                let ky = ry * KAPPA;
                Some(vec![
                    PathVerb::MoveTo(x + rx, y),
                    PathVerb::LineTo(x + w - rx, y),
                    PathVerb::CubicTo(x + w - rx + kx, y, x + w, y + ry - ky, x + w, y + ry),
                    PathVerb::LineTo(x + w, y + h - ry),
                    PathVerb::CubicTo(x + w, y + h - ry + ky, x + w - rx + kx, y + h, x + w - rx, y + h),
                    PathVerb::LineTo(x + rx, y + h),
                    PathVerb::CubicTo(x + rx - kx, y + h, x, y + h - ry + ky, x, y + h - ry),
                    PathVerb::LineTo(x, y + ry),
                    PathVerb::CubicTo(x, y + ry - ky, x + rx - kx, y, x + rx, y),
                    PathVerb::Close,
                ])
            }
        }
        "circle" => {
            let cx = node.attr("cx").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let cy = node.attr("cy").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let r = node.attr("r").and_then(parse_svg_length_px)?;
            Some(ellipse_verbs(cx, cy, r, r))
        }
        "ellipse" => {
            let cx = node.attr("cx").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let cy = node.attr("cy").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let rx = node.attr("rx").and_then(parse_svg_length_px)?;
            let ry = node.attr("ry").and_then(parse_svg_length_px)?;
            Some(ellipse_verbs(cx, cy, rx, ry))
        }
        "line" => {
            let x1 = node.attr("x1").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let y1 = node.attr("y1").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let x2 = node.attr("x2").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let y2 = node.attr("y2").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(vec![PathVerb::MoveTo(x1, y1), PathVerb::LineTo(x2, y2)])
        }
        "polyline" | "polygon" => {
            let coords = parse_float_list(node.attr("points")?);
            if coords.len() < 4 {
                return None;
            }
            let mut verbs = Vec::with_capacity(coords.len() / 2 + 1);
            verbs.push(PathVerb::MoveTo(coords[0], coords[1]));
            for pair in coords[2..].as_chunks::<2>().0 {
                verbs.push(PathVerb::LineTo(pair[0], pair[1]));
            }
            if node.local_name.eq_ignore_ascii_case("polygon") {
                verbs.push(PathVerb::Close);
            }
            Some(verbs)
        }
        _ => None,
    }
}

fn ellipse_verbs(cx: f64, cy: f64, rx: f64, ry: f64) -> Vec<PathVerb> {
    const KAPPA: f64 = 0.5522847498;
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    vec![
        PathVerb::MoveTo(cx + rx, cy),
        PathVerb::CubicTo(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry),
        PathVerb::CubicTo(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy),
        PathVerb::CubicTo(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry),
        PathVerb::CubicTo(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy),
        PathVerb::Close,
    ]
}

fn parse_float_list(raw: &str) -> Vec<f64> {
    let mut scanner = PathScanner {
        bytes: raw.as_bytes(),
        source: raw,
        pos: 0,
    };
    let mut out = Vec::new();
    while let Some(num) = scanner.next_number() {
        out.push(num);
    }
    out
}

struct PathScanner<'a> {
    bytes: &'a [u8],
    source: &'a str,
    pos: usize,
}

impl<'a> PathScanner<'a> {
    fn skip_seps(&mut self) {
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_whitespace() || self.bytes[self.pos] == b',')
        {
            self.pos += 1;
        }
    }

    fn peek_command(&mut self) -> Option<char> {
        self.skip_seps();
        let ch = *self.bytes.get(self.pos)?;
        ch.is_ascii_alphabetic().then(|| char::from(ch))
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_seps();
        match self.bytes.get(self.pos)? {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn next_number(&mut self) -> Option<f64> {
        self.skip_seps();
        let start = self.pos;
        if start >= self.bytes.len() {
            return None;
        }
        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut saw_digit = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            saw_digit = true;
            self.pos += 1;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                saw_digit = true;
                self.pos += 1;
            }
        }
        if !saw_digit {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_pos = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                exp_digits = true;
                self.pos += 1;
            }
            if !exp_digits {
                self.pos = exp_pos;
            }
        }
        self.source[start..self.pos].parse::<f64>().ok()
    }
}

fn parse_path_data(d: &str) -> Vec<PathVerb> {
    let mut scanner = PathScanner {
        bytes: d.as_bytes(),
        source: d,
        pos: 0,
    };
    let mut verbs = Vec::new();
    let mut cur_x = 0.0f64;
    let mut cur_y = 0.0f64;
    let mut sub_x = 0.0f64;
    let mut sub_y = 0.0f64;
    let mut last_cubic_ctrl: Option<(f64, f64)> = None;
    let mut last_quad_ctrl: Option<(f64, f64)> = None;
    let mut cmd = 'M';

    loop {
        if let Some(next_cmd) = scanner.peek_command() {
            cmd = next_cmd;
            scanner.pos += 1;
        } else if scanner.pos >= scanner.bytes.len() {
            break;
        }

        let is_rel = cmd.is_ascii_lowercase();
        match cmd.to_ascii_uppercase() {
            'M' => {
                let (Some(mut x), Some(mut y)) = (scanner.next_number(), scanner.next_number())
                else {
                    break;
                };
                if is_rel {
                    x += cur_x;
                    y += cur_y;
                }
                verbs.push(PathVerb::MoveTo(x, y));
                cur_x = x;
                cur_y = y;
                sub_x = x;
                sub_y = y;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                // M 后续隐式重复坐标按 L 处理
                cmd = if is_rel { 'l' } else { 'L' };
            }
            'L' => {
                let (Some(mut x), Some(mut y)) = (scanner.next_number(), scanner.next_number())
                else {
                    break;
                };
                if is_rel {
                    x += cur_x;
                    y += cur_y;
                }
                verbs.push(PathVerb::LineTo(x, y));
                cur_x = x;
                cur_y = y;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'H' => {
                let Some(mut x) = scanner.next_number() else {
                    break;
                };
                if is_rel {
                    x += cur_x;
                }
                verbs.push(PathVerb::LineTo(x, cur_y));
                cur_x = x;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'V' => {
                let Some(mut y) = scanner.next_number() else {
                    break;
                };
                if is_rel {
                    y += cur_y;
                }
                verbs.push(PathVerb::LineTo(cur_x, y));
                cur_y = y;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'C' => {
                let (Some(mut x1), Some(mut y1), Some(mut x2), Some(mut y2), Some(mut x), Some(mut y)) = (
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                ) else {
                    break;
                };
                if is_rel {
                    x1 += cur_x;
                    y1 += cur_y;
                    x2 += cur_x;
                    y2 += cur_y;
                    x += cur_x;
                    y += cur_y;
                }
                verbs.push(PathVerb::CubicTo(x1, y1, x2, y2, x, y));
                last_cubic_ctrl = Some((x2, y2));
                last_quad_ctrl = None;
                cur_x = x;
                cur_y = y;
            }
            'S' => {
                let (Some(mut x2), Some(mut y2), Some(mut x), Some(mut y)) = (
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                ) else {
                    break;
                };
                if is_rel {
                    x2 += cur_x;
                    y2 += cur_y;
                    x += cur_x;
                    y += cur_y;
                }
                let (x1, y1) = match last_cubic_ctrl {
                    Some((px, py)) => (2.0 * cur_x - px, 2.0 * cur_y - py),
                    None => (cur_x, cur_y),
                };
                verbs.push(PathVerb::CubicTo(x1, y1, x2, y2, x, y));
                last_cubic_ctrl = Some((x2, y2));
                last_quad_ctrl = None;
                cur_x = x;
                cur_y = y;
            }
            'Q' => {
                let (Some(mut qx), Some(mut qy), Some(mut x), Some(mut y)) = (
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                ) else {
                    break;
                };
                if is_rel {
                    qx += cur_x;
                    qy += cur_y;
                    x += cur_x;
                    y += cur_y;
                }
                let c1x = cur_x + (2.0 / 3.0) * (qx - cur_x);
                let c1y = cur_y + (2.0 / 3.0) * (qy - cur_y);
                let c2x = x + (2.0 / 3.0) * (qx - x);
                let c2y = y + (2.0 / 3.0) * (qy - y);
                verbs.push(PathVerb::CubicTo(c1x, c1y, c2x, c2y, x, y));
                last_quad_ctrl = Some((qx, qy));
                last_cubic_ctrl = None;
                cur_x = x;
                cur_y = y;
            }
            'T' => {
                let (Some(mut x), Some(mut y)) = (scanner.next_number(), scanner.next_number())
                else {
                    break;
                };
                if is_rel {
                    x += cur_x;
                    y += cur_y;
                }
                let (qx, qy) = match last_quad_ctrl {
                    Some((px, py)) => (2.0 * cur_x - px, 2.0 * cur_y - py),
                    None => (cur_x, cur_y),
                };
                let c1x = cur_x + (2.0 / 3.0) * (qx - cur_x);
                let c1y = cur_y + (2.0 / 3.0) * (qy - cur_y);
                let c2x = x + (2.0 / 3.0) * (qx - x);
                let c2y = y + (2.0 / 3.0) * (qy - y);
                verbs.push(PathVerb::CubicTo(c1x, c1y, c2x, c2y, x, y));
                last_quad_ctrl = Some((qx, qy));
                last_cubic_ctrl = None;
                cur_x = x;
                cur_y = y;
            }
            'A' => {
                let (Some(rx), Some(ry), Some(x_rot), Some(large_arc), Some(sweep), Some(mut x), Some(mut y)) = (
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_number(),
                    scanner.next_flag(),
                    scanner.next_flag(),
                    scanner.next_number(),
                    scanner.next_number(),
                ) else {
                    break;
                };
                if is_rel {
                    x += cur_x;
                    y += cur_y;
                }
                arc_to_cubics(cur_x, cur_y, rx, ry, x_rot, large_arc, sweep, x, y, &mut verbs);
                cur_x = x;
                cur_y = y;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'Z' => {
                verbs.push(PathVerb::Close);
                cur_x = sub_x;
                cur_y = sub_y;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                if scanner.peek_command().is_none() && scanner.next_number().is_none() {
                    break;
                }
            }
            _ => break,
        }
    }
    verbs
}

/// W3C SVG 1.1 F.6.5 椭圆弧参数转三次贝塞尔段
#[allow(clippy::too_many_arguments)]
fn arc_to_cubics(
    x1: f64,
    y1: f64,
    mut rx: f64,
    mut ry: f64,
    x_axis_rotation_deg: f64,
    large_arc: bool,
    sweep: bool,
    x2: f64,
    y2: f64,
    out: &mut Vec<PathVerb>,
) {
    if (x1 - x2).abs() < 1e-7 && (y1 - y2).abs() < 1e-7 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-7 || ry < 1e-7 {
        out.push(PathVerb::LineTo(x2, y2));
        return;
    }
    let phi = x_axis_rotation_deg * PI / 180.0;
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let rx_sq = rx * rx;
    let ry_sq = ry * ry;
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;

    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let root = lambda.sqrt();
        rx *= root;
        ry *= root;
    }
    let rx_sq = rx * rx;
    let ry_sq = ry * ry;
    let denom = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let numer = (rx_sq * ry_sq - denom).max(0.0);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (numer / denom.max(1e-12)).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * -(ry * x1p / rx);

    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = uy.atan2(ux);
    let mut dtheta = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= 2.0 * PI;
    } else if sweep && dtheta < 0.0 {
        dtheta += 2.0 * PI;
    }

    let segments = ((dtheta.abs() / (PI * 0.5)).ceil() as usize).max(1);
    let step = dtheta / (segments as f64);
    let alpha = (4.0 / 3.0) * (step * 0.25).tan();

    for seg_idx in 0..segments {
        let a1 = theta1 + (seg_idx as f64) * step;
        let a2 = a1 + step;
        let (s1, c1) = a1.sin_cos();
        let (s2, c2) = a2.sin_cos();

        let p1 = (c1 - alpha * s1, s1 + alpha * c1);
        let p2 = (c2 + alpha * s2, s2 - alpha * c2);
        let ep = (c2, s2);

        let map_pt = |(px, py): (f64, f64)| -> (f64, f64) {
            let sx = px * rx;
            let sy = py * ry;
            (
                cos_phi * sx - sin_phi * sy + cx,
                sin_phi * sx + cos_phi * sy + cy,
            )
        };
        let (c1x, c1y) = map_pt(p1);
        let (c2x, c2y) = map_pt(p2);
        let (ex, ey) = map_pt(ep);
        out.push(PathVerb::CubicTo(c1x, c1y, c2x, c2y, ex, ey));
    }
}

// ── 4× 纵向超采样扫描线抗锯齿光栅化器 ──

fn rasterize_scene(scene: &ParsedSvgScene) -> RgbaImage {
    let w = scene.canvas_w as usize;
    let h = scene.canvas_h as usize;
    // 预乘 RGBA 浮点画布 [r, g, b, a] 0.0..=1.0
    let mut accum = vec![[0.0f32; 4]; w * h];

    for cmd in &scene.commands {
        let combined = scene.root_transform.multiply(cmd.transform);
        let subpaths = flatten_verbs(&cmd.verbs, combined);
        if subpaths.is_empty() {
            continue;
        }
        let bbox = compute_polylines_bbox(&subpaths);

        // 1. 填充路径
        if !matches!(cmd.style.fill, Paint::None) {
            let closed_edges = build_closed_edges(&subpaths);
            let alpha_mul = (cmd.style.fill_opacity * cmd.style.opacity).clamp(0.0, 1.0);
            if !closed_edges.is_empty() && alpha_mul > 0.0 {
                rasterize_edges(
                    &closed_edges,
                    cmd.style.fill_rule,
                    cmd.style.fill,
                    alpha_mul,
                    bbox,
                    &scene.gradients,
                    w,
                    h,
                    &mut accum,
                );
            }
        }

        // 2. 描边路径（展开为带厚度的闭合轮廓边集合）
        if !matches!(cmd.style.stroke, Paint::None) && cmd.style.stroke_width > 0.0 {
            let stroke_px = cmd.style.stroke_width * combined.avg_scale();
            let alpha_mul = (cmd.style.stroke_opacity * cmd.style.opacity).clamp(0.0, 1.0);
            if stroke_px > 0.05 && alpha_mul > 0.0 {
                let stroke_edges = build_stroke_edges(&subpaths, stroke_px * 0.5);
                rasterize_edges(
                    &stroke_edges,
                    FillRule::NonZero,
                    cmd.style.stroke,
                    alpha_mul,
                    bbox,
                    &scene.gradients,
                    w,
                    h,
                    &mut accum,
                );
            }
        }
    }

    let mut out = RgbaImage::new(scene.canvas_w, scene.canvas_h);
    for y in 0..h {
        for x in 0..w {
            let [pr, pg, pb, pa] = accum[y * w + x];
            if pa <= 1e-5 {
                out.put_pixel(x as u32, y as u32, Rgba([0, 0, 0, 0]));
            } else {
                let inv_a = 1.0 / pa;
                let r = ((pr * inv_a * 255.0).round()).clamp(0.0, 255.0) as u8;
                let g = ((pg * inv_a * 255.0).round()).clamp(0.0, 255.0) as u8;
                let b = ((pb * inv_a * 255.0).round()).clamp(0.0, 255.0) as u8;
                let a = ((pa * 255.0).round()).clamp(0.0, 255.0) as u8;
                out.put_pixel(x as u32, y as u32, Rgba([r, g, b, a]));
            }
        }
    }
    out
}

#[derive(Clone)]
struct PolySubpath {
    points: Vec<(f64, f64)>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    dir: i32,
}

fn flatten_verbs(verbs: &[PathVerb], tf: Affine2D) -> Vec<PolySubpath> {
    let mut subpaths = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();
    for verb in verbs {
        match *verb {
            PathVerb::MoveTo(x, y) => {
                if current.len() >= 2 {
                    subpaths.push(PolySubpath {
                        points: std::mem::take(&mut current),
                        closed: false,
                    });
                } else {
                    current.clear();
                }
                current.push(tf.apply(x, y));
            }
            PathVerb::LineTo(x, y) => {
                if current.is_empty() {
                    current.push(tf.apply(0.0, 0.0));
                }
                current.push(tf.apply(x, y));
            }
            PathVerb::CubicTo(x1, y1, x2, y2, x, y) => {
                let p0 = current.last().copied().unwrap_or_else(|| tf.apply(0.0, 0.0));
                if current.is_empty() {
                    current.push(p0);
                }
                let p1 = tf.apply(x1, y1);
                let p2 = tf.apply(x2, y2);
                let p3 = tf.apply(x, y);
                subdivide_cubic(p0, p1, p2, p3, 0, &mut current);
            }
            PathVerb::Close => {
                if current.len() >= 2 {
                    subpaths.push(PolySubpath {
                        points: std::mem::take(&mut current),
                        closed: true,
                    });
                } else {
                    current.clear();
                }
            }
        }
    }
    if current.len() >= 2 {
        subpaths.push(PolySubpath {
            points: current,
            closed: false,
        });
    }
    subpaths
}

fn subdivide_cubic(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    depth: u8,
    out: &mut Vec<(f64, f64)>,
) {
    if depth >= 10 || cubic_is_flat(p0, p1, p2, p3) {
        out.push(p3);
        return;
    }
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let p23 = midpoint(p2, p3);
    let p012 = midpoint(p01, p12);
    let p123 = midpoint(p12, p23);
    let mid = midpoint(p012, p123);
    subdivide_cubic(p0, p01, p012, mid, depth + 1, out);
    subdivide_cubic(mid, p123, p23, p3, depth + 1, out);
}

fn midpoint(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5)
}

fn cubic_is_flat(p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) -> bool {
    let ux = 3.0 * p1.0 - 2.0 * p0.0 - p3.0;
    let uy = 3.0 * p1.1 - 2.0 * p0.1 - p3.1;
    let vx = 3.0 * p2.0 - 2.0 * p3.0 - p0.0;
    let vy = 3.0 * p2.1 - 2.0 * p3.1 - p0.1;
    let max_x = (ux * ux).max(vx * vx);
    let max_y = (uy * uy).max(vy * vy);
    (max_x + max_y) <= 16.0 * CURVE_FLATNESS_SQ
}

fn compute_polylines_bbox(subpaths: &[PolySubpath]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for sp in subpaths {
        for &(x, y) in &sp.points {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    (min_x, min_y, (max_x - min_x).max(1.0), (max_y - min_y).max(1.0))
}

fn push_edge(edges: &mut Vec<Edge>, a: (f64, f64), b: (f64, f64)) {
    if (a.1 - b.1).abs() < 1e-9 {
        return;
    }
    if a.1 < b.1 {
        edges.push(Edge {
            x0: a.0,
            y0: a.1,
            x1: b.0,
            y1: b.1,
            dir: 1,
        });
    } else {
        edges.push(Edge {
            x0: b.0,
            y0: b.1,
            x1: a.0,
            y1: a.1,
            dir: -1,
        });
    }
}

fn build_closed_edges(subpaths: &[PolySubpath]) -> Vec<Edge> {
    let mut edges = Vec::new();
    for sp in subpaths {
        if sp.points.len() < 2 {
            continue;
        }
        for win in sp.points.windows(2) {
            push_edge(&mut edges, win[0], win[1]);
        }
        let first = sp.points[0];
        let last = sp.points[sp.points.len() - 1];
        push_edge(&mut edges, last, first);
    }
    edges
}

fn build_stroke_edges(subpaths: &[PolySubpath], half_w: f64) -> Vec<Edge> {
    let mut edges = Vec::new();
    for sp in subpaths {
        let pts = &sp.points;
        if pts.len() < 2 {
            continue;
        }
        let seg_count = if sp.closed { pts.len() } else { pts.len() - 1 };
        for idx in 0..seg_count {
            let a = pts[idx];
            let b = pts[(idx + 1) % pts.len()];
            let dx = b.0 - a.0;
            let dy = b.1 - a.1;
            let len = dx.hypot(dy);
            if len < 1e-6 {
                continue;
            }
            let nx = -dy / len * half_w;
            let ny = dx / len * half_w;
            let q0 = (a.0 + nx, a.1 + ny);
            let q1 = (b.0 + nx, b.1 + ny);
            let q2 = (b.0 - nx, b.1 - ny);
            let q3 = (a.0 - nx, a.1 - ny);
            push_edge(&mut edges, q0, q1);
            push_edge(&mut edges, q1, q2);
            push_edge(&mut edges, q2, q3);
            push_edge(&mut edges, q3, q0);
        }
        // 在顶点处补一个 8 边形圆角衔接块消除折角缺口
        if half_w >= 0.75 {
            for &(vx, vy) in pts {
                let mut prev = (vx + half_w, vy);
                for step in 1..=8 {
                    let ang = (step as f64) * (2.0 * PI / 8.0);
                    let cur = (vx + half_w * ang.cos(), vy + half_w * ang.sin());
                    push_edge(&mut edges, prev, cur);
                    prev = cur;
                }
            }
        }
    }
    edges
}

#[allow(clippy::too_many_arguments)]
fn rasterize_edges(
    edges: &[Edge],
    fill_rule: FillRule,
    paint: Paint,
    alpha_mul: f64,
    bbox: (f64, f64, f64, f64),
    gradients: &[GradientDef],
    width: usize,
    height: usize,
    accum: &mut [[f32; 4]],
) {
    let mut min_y = height;
    let mut max_y = 0usize;
    for edge in edges {
        let top = (edge.y0.floor().max(0.0) as usize).min(height);
        let bot = (edge.y1.ceil().max(0.0) as usize).min(height);
        min_y = min_y.min(top);
        max_y = max_y.max(bot);
    }
    if min_y >= max_y {
        return;
    }

    // 4× 纵向子扫描线 + 横向精确像素积分覆盖率（Analytical Box Filter AA）
    const SUB_SAMPLES: usize = 4;
    let mut row_cov = vec![0.0f32; width];
    let mut crossings: Vec<(f64, i32)> = Vec::with_capacity(32);

    for py in min_y..max_y {
        row_cov.fill(0.0);
        let mut touched_min_x = width;
        let mut touched_max_x = 0usize;

        for sub in 0..SUB_SAMPLES {
            let scan_y = (py as f64) + ((sub as f64) + 0.5) / (SUB_SAMPLES as f64);
            crossings.clear();
            for edge in edges {
                if scan_y >= edge.y0 && scan_y < edge.y1 {
                    let t = (scan_y - edge.y0) / (edge.y1 - edge.y0);
                    let ix = edge.x0 + t * (edge.x1 - edge.x0);
                    crossings.push((ix, edge.dir));
                }
            }
            if crossings.len() < 2 {
                continue;
            }
            crossings.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

            let mut winding = 0i32;
            let mut span_start: Option<f64> = None;
            for &(ix, dir) in &crossings {
                let was_inside = match fill_rule {
                    FillRule::NonZero => winding != 0,
                    FillRule::EvenOdd => (winding & 1) != 0,
                };
                winding += dir;
                let now_inside = match fill_rule {
                    FillRule::NonZero => winding != 0,
                    FillRule::EvenOdd => (winding & 1) != 0,
                };
                if !was_inside && now_inside {
                    span_start = Some(ix);
                } else if was_inside
                    && !now_inside
                    && let Some(x_left) = span_start.take()
                {
                    let x0 = x_left.clamp(0.0, width as f64);
                    let x1 = ix.clamp(0.0, width as f64);
                    if x1 > x0 {
                        let start_px = (x0.floor() as usize).min(width - 1);
                        let end_px = ((x1.ceil() as usize).min(width)).max(start_px + 1);
                        touched_min_x = touched_min_x.min(start_px);
                        touched_max_x = touched_max_x.max(end_px);
                        for (px, cov_cell) in row_cov
                            .iter_mut()
                            .enumerate()
                            .take(end_px)
                            .skip(start_px)
                        {
                            let left = x0.max(px as f64);
                            let right = x1.min((px + 1) as f64);
                            if right > left {
                                *cov_cell += ((right - left) / (SUB_SAMPLES as f64)) as f32;
                            }
                        }
                    }
                }
            }
        }

        if touched_min_x >= touched_max_x {
            continue;
        }
        let row_base = py * width;
        for px in touched_min_x..touched_max_x {
            let cov = row_cov[px].clamp(0.0, 1.0);
            if cov <= 1e-4 {
                continue;
            }
            let sample_rgba = sample_paint(
                paint,
                (px as f64) + 0.5,
                (py as f64) + 0.5,
                bbox,
                gradients,
            );
            let src_a = (f32::from(sample_rgba[3]) / 255.0) * (alpha_mul as f32) * cov;
            if src_a <= 1e-5 {
                continue;
            }
            let src_r = (f32::from(sample_rgba[0]) / 255.0) * src_a;
            let src_g = (f32::from(sample_rgba[1]) / 255.0) * src_a;
            let src_b = (f32::from(sample_rgba[2]) / 255.0) * src_a;
            let dst = &mut accum[row_base + px];
            let inv = 1.0 - src_a;
            dst[0] = src_r + dst[0] * inv;
            dst[1] = src_g + dst[1] * inv;
            dst[2] = src_b + dst[2] * inv;
            dst[3] = src_a + dst[3] * inv;
        }
    }
}

fn sample_paint(
    paint: Paint,
    x: f64,
    y: f64,
    bbox: (f64, f64, f64, f64),
    gradients: &[GradientDef],
) -> [u8; 4] {
    match paint {
        Paint::None => [0, 0, 0, 0],
        Paint::Solid(c) => c,
        Paint::GradientRef(idx) => {
            let Some(grad) = gradients.get(idx) else {
                return [0, 0, 0, 255];
            };
            match grad {
                GradientDef::Linear {
                    x1,
                    y1,
                    x2,
                    y2,
                    object_bbox,
                    stops,
                } => {
                    let (gx1, gy1, gx2, gy2) = if *object_bbox {
                        (
                            bbox.0 + x1 * bbox.2,
                            bbox.1 + y1 * bbox.3,
                            bbox.0 + x2 * bbox.2,
                            bbox.1 + y2 * bbox.3,
                        )
                    } else {
                        (*x1, *y1, *x2, *y2)
                    };
                    let dx = gx2 - gx1;
                    let dy = gy2 - gy1;
                    let denom = (dx * dx + dy * dy).max(1e-9);
                    let t = (((x - gx1) * dx + (y - gy1) * dy) / denom).clamp(0.0, 1.0);
                    interpolate_stops(stops, t)
                }
                GradientDef::Radial {
                    cx,
                    cy,
                    r,
                    object_bbox,
                    stops,
                } => {
                    let (tx, ty, rad) = if *object_bbox {
                        (
                            (x - bbox.0) / bbox.2 - cx,
                            (y - bbox.1) / bbox.3 - cy,
                            *r,
                        )
                    } else {
                        (x - cx, y - cy, *r)
                    };
                    let t = (tx.hypot(ty) / rad.max(1e-6)).clamp(0.0, 1.0);
                    interpolate_stops(stops, t)
                }
            }
        }
    }
}

fn interpolate_stops(stops: &[GradientStop], t: f64) -> [u8; 4] {
    if stops.is_empty() {
        return [0, 0, 0, 255];
    }
    if t <= stops[0].offset || stops.len() == 1 {
        return stops[0].color;
    }
    for win in stops.windows(2) {
        if t <= win[1].offset {
            let span = (win[1].offset - win[0].offset).max(1e-9);
            let frac = ((t - win[0].offset) / span).clamp(0.0, 1.0);
            let lerp = |a: u8, b: u8| -> u8 {
                (f64::from(a) + (f64::from(b) - f64::from(a)) * frac)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            return [
                lerp(win[0].color[0], win[1].color[0]),
                lerp(win[0].color[1], win[1].color[1]),
                lerp(win[0].color[2], win[1].color[2]),
                lerp(win[0].color[3], win[1].color[3]),
            ];
        }
    }
    stops[stops.len() - 1].color
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_svg_with_gradient_and_exports_vector_pdf() {
        let svg_xml = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
          <defs>
            <linearGradient id="bg" x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stop-color="#376db5"/>
              <stop offset="100%" stop-color="#5b9bd5"/>
            </linearGradient>
          </defs>
          <rect x="4" y="4" width="56" height="56" rx="12" fill="url(#bg)"/>
          <path d="M 20 20 L 44 20 L 20 44 L 44 44" fill="none" stroke="#ffffff" stroke-width="5"/>
        </svg>"##;

        let hdr = read_svg_header(svg_xml.as_bytes()).expect("svg header");
        assert_eq!((hdr.width, hdr.height), (64, 64));

        let img = decode_svg(svg_xml.as_bytes()).expect("decode svg");
        assert_eq!(img.dimensions(), (64, 64));
        // 中心对角线落在白色 Z 笔画上，四角外侧为透明
        assert_eq!(img.get_pixel(0, 0)[3], 0);
        let center = img.get_pixel(32, 32);
        assert!(center[0] > 200 && center[3] == 255, "center={center:?}");

        let dir = std::env::temp_dir().join(format!("zpack-svg-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let svg_file = dir.join("icon.svg");
        let pdf_file = dir.join("icon.pdf");
        std::fs::write(&svg_file, svg_xml).expect("write svg");
        let (pw, ph, size) =
            convert_svg_to_pdf(&svg_file.to_string_lossy(), &pdf_file.to_string_lossy())
                .expect("svg -> pdf");
        assert_eq!((pw, ph), (64, 64));
        assert!(size > 100);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
