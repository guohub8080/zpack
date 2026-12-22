//! 页树：按 PDF 的继承规则读出每页的有效属性。
//!
//! lopdf 的页面迭代器只认带 `/Type /Page` 的节点，页面字典漏写 `/Type` 时会被静默跳过
//! （poppler / pdfcpu / 各种阅读器都照常当页面看），所以页树在这里自己走一遍。
//! `/MediaBox` `/CropBox` `/Rotate` `/Resources` 沿 `/Parent` 链继承，也在这里解析成每页的有效值。
//! 「这一页有没有文字」的判定（页面或它用到的表单 XObject 声明了字体）也在这里。

use std::collections::HashSet;

use lopdf::{Dictionary, Document, Object, ObjectId};

use super::accessor::{DictEntry, array_of, catalog_of, dict_of, name_of, reference_of};

/// 页树的最大深度（防环——规范的树到不了这么深）
const MAX_TREE_DEPTH: usize = 256;
/// 沿 /Parent 链找继承属性时最多向上走的层数
const MAX_ANCESTORS: usize = 256;
/// 一串间接引用最多解几层
const MAX_DEREFERENCE_DEPTH: usize = 64;
/// 判断有没有文字时，最多钻进几层表单 XObject
const MAX_FORM_DEPTH: usize = 16;

/// PDF 的 1/72 英寸点数
const POINTS_PER_INCH: f64 = 72.0;

/// 页面的一个矩形框（pt）：左下角与右上角，已归一成「左 ≤ 右、下 ≤ 上」
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub bottom: f64,
    pub right: f64,
    pub top: f64,
}

impl Rect {
    /// 左下角在前的四个数；写反了的角在这里换回来
    pub fn new(left: f64, bottom: f64, right: f64, top: f64) -> Self {
        let (left, right) = if right < left {
            (right, left)
        } else {
            (left, right)
        };
        let (bottom, top) = if top < bottom {
            (top, bottom)
        } else {
            (bottom, top)
        };
        Self {
            left,
            bottom,
            right,
            top,
        }
    }

    pub fn width(&self) -> f64 {
        self.right - self.left
    }

    pub fn height(&self) -> f64 {
        self.top - self.bottom
    }

    pub fn is_landscape(&self) -> bool {
        self.width() > self.height()
    }

    /// 两框的交集；不相交时是 None
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let left = self.left.max(other.left);
        let bottom = self.bottom.max(other.bottom);
        let right = self.right.min(other.right);
        let top = self.top.min(other.top);
        (right > left && top > bottom).then_some(Rect {
            left,
            bottom,
            right,
            top,
        })
    }

    /// PDF 数组写法 `[左 下 右 上]`
    pub fn to_object(&self) -> Object {
        Object::Array(
            [self.left, self.bottom, self.right, self.top]
                .into_iter()
                .map(Object::from)
                .collect(),
        )
    }
}

/// PDF 缺省的媒体框：Letter（8.5 × 11 英寸）——页面与祖先都没写 /MediaBox 时按它算
pub fn default_media_box() -> Rect {
    Rect {
        left: 0.0,
        bottom: 0.0,
        right: 8.5 * POINTS_PER_INCH,
        top: 11.0 * POINTS_PER_INCH,
    }
}

/// 页树里的一页：对象号 + 页面字典的原样拷贝 + 解析后的有效属性
#[derive(Debug, Clone)]
pub struct PageInfo {
    pub id: ObjectId,
    /// 页面字典的原样拷贝（要改页面时在它上面改，再写回文档）
    pub dict: Dictionary,
    pub media_box: Rect,
    /// 实际显示的框：裁剪框（与媒体框求交）；没写裁剪框就是媒体框
    pub crop_box: Rect,
    /// 有效旋转角（含继承的），归一到 0..359，顺时针
    pub rotate: i64,
}

impl PageInfo {
    /// 观看态的宽高：旋转 90 / 270 时对调
    pub fn viewing_size(&self) -> (f64, f64) {
        let (width, height) = (self.crop_box.width(), self.crop_box.height());
        if self.rotate == 90 || self.rotate == 270 {
            (height, width)
        } else {
            (width, height)
        }
    }
}

/// 一串间接引用解到底；解不动（对象缺失、层数太深）就是 None
pub fn resolve<'a>(document: &'a Document, mut object: &'a Object) -> Option<&'a Object> {
    for _ in 0..MAX_DEREFERENCE_DEPTH {
        match object {
            Object::Reference(object_id) => object = document.get_object(*object_id).ok()?,
            other => return Some(other),
        }
    }
    None
}

/// 数字（整数或实数）；别的类型不算
pub fn number_of(object: &Object) -> Option<f64> {
    object.as_float_f64().ok().filter(|value| value.is_finite())
}

/// 矩形数组 `[左 下 右 上]`：不是四个数、或里有非数字，就是 None
pub fn rect_of(document: &Document, object: &Object) -> Option<Rect> {
    let array = array_of(resolve(document, object)?)?;
    if array.len() != 4 {
        return None;
    }
    let mut corners = [0.0f64; 4];
    for (corner, item) in corners.iter_mut().zip(array) {
        *corner = number_of(resolve(document, item)?)?;
    }
    Some(Rect::new(corners[0], corners[1], corners[2], corners[3]))
}

/// 页面继承来的某个属性（自己写的，或沿 /Parent 链找到的），引用解到底之后的拷贝
pub fn inherited_attribute(
    document: &Document,
    page_dict: &Dictionary,
    key: &[u8],
) -> Option<Object> {
    inherited(document, page_dict, key)
        .and_then(|value| resolve(document, value))
        .cloned()
}

/// 沿 /Parent 链找继承属性：页面自己写了就用它自己的，否则逐级问祖先。
/// 写成 null 的当没有（不遮蔽祖先）
fn inherited<'a>(
    document: &'a Document,
    page_dict: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Object> {
    let mut current = page_dict;
    for _ in 0..MAX_ANCESTORS {
        if let Ok(value) = current.get(key)
            && !value.is_null()
        {
            return Some(value);
        }
        let parent = current.entry(b"Parent").and_then(reference_of)?;
        current = document.get_dictionary(parent).ok()?;
    }
    None
}

/// 页树里的全部页面，按阅读顺序。读不出字典的子节点照占一页的位置（阅读器把它画成空白页）
pub fn page_ids(document: &Document) -> Result<Vec<ObjectId>, String> {
    let pages_root = catalog_of(document)
        .and_then(|catalog| catalog.entry(b"Pages"))
        .and_then(reference_of)
        .ok_or_else(|| "PDF 的目录里没有页树（缺少 /Pages）".to_string())?;
    if document.get_dictionary(pages_root).is_err() {
        return Err("PDF 的页树读不出来（文件可能被截断）".to_string());
    }
    let mut pages = Vec::new();
    walk_pages(document, pages_root, 0, &mut HashSet::new(), &mut pages);
    Ok(pages)
}

fn walk_pages(
    document: &Document,
    node_id: ObjectId,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
    pages: &mut Vec<ObjectId>,
) {
    // 环与过深的树到此为止
    if depth > MAX_TREE_DEPTH || !visited.insert(node_id) {
        return;
    }
    let Ok(node) = document.get_dictionary(node_id) else {
        // 子节点引用的对象不在（文件被截断）：占一页的位置，由调用方报不完整
        pages.push(node_id);
        return;
    };
    // 中间节点看 /Type /Pages；没写 /Type 但带 /Kids 的也当中间节点
    let is_branch = match node.entry(b"Type").and_then(name_of) {
        Some(type_name) => type_name == b"Pages",
        None => node.has(b"Kids"),
    };
    if !is_branch {
        pages.push(node_id);
        return;
    }
    let Some(kids) = node
        .entry(b"Kids")
        .and_then(|kids| resolve(document, kids))
        .and_then(array_of)
    else {
        return;
    };
    for kid in kids {
        if let Ok(kid_id) = kid.as_reference() {
            walk_pages(document, kid_id, depth + 1, visited, pages);
        }
    }
}

/// 页面的有效属性：媒体框、裁剪框、旋转角
pub fn page_info(document: &Document, page_id: ObjectId) -> PageInfo {
    // 页面字典读不出来（对象缺失）时按缺省值报：Letter、不转
    let dict = document
        .get_dictionary(page_id)
        .cloned()
        .unwrap_or_default();
    let media_box = inherited(document, &dict, b"MediaBox")
        .and_then(|value| rect_of(document, value))
        .unwrap_or_else(default_media_box);
    // 阅读器显示的是裁剪框与媒体框的交集；裁剪框整个落在媒体框外面时按媒体框算
    let crop_box = inherited(document, &dict, b"CropBox")
        .and_then(|value| rect_of(document, value))
        .and_then(|crop| crop.intersection(&media_box))
        .unwrap_or(media_box);
    let rotate = inherited(document, &dict, b"Rotate")
        .and_then(|value| resolve(document, value))
        .and_then(number_of)
        .map(|degrees| degrees as i64)
        .unwrap_or(0)
        .rem_euclid(360);
    PageInfo {
        id: page_id,
        dict,
        media_box,
        crop_box,
        rotate,
    }
}

/// 全部页面的有效属性（下标 = 页码 − 1）
pub fn page_infos(document: &Document) -> Result<Vec<PageInfo>, String> {
    Ok(page_ids(document)?
        .into_iter()
        .map(|page_id| page_info(document, page_id))
        .collect())
}

/// 这一页声明了字体吗——含继承的资源，也看资源里的表单 XObject 自己声明的字体
/// （文字画在表单里的页面同样会被缩放变形，只看页面自己的资源会漏判）
pub fn page_has_font(document: &Document, page_dict: &Dictionary) -> bool {
    inherited(document, page_dict, b"Resources")
        .and_then(|resources| resolve(document, resources))
        .is_some_and(|resources| {
            resources_declare_font(document, resources, 0, &mut HashSet::new())
        })
}

/// 读取页面主光栅图（`/Subtype /Image` XObject，含继承资源与嵌套 `/Form` XObject）的观看态像素宽高。
/// - 仅扫描对象头字典，**零流解压开销**；
/// - 页面存在多张内嵌图（如主扫描图 + 角落印章或遮罩）时，优先选非 `/ImageMask` 且像素面积最大的一张，
///   仅存在 `/ImageMask`（如 1-bit CCITT 传真扫描页）时回落到面积最大的掩模图；
/// - 若页面有效旋转角为 90° / 270°，按观看态对调 `(height_px, width_px)`，与 [`PageInfo::viewing_size`] 对齐。
pub fn page_primary_image_pixels(document: &Document, info: &PageInfo) -> Option<(u32, u32)> {
    let resources = inherited(document, &info.dict, b"Resources")
        .and_then(|res| resolve(document, res))?;
    let mut best_color: Option<(u32, u32, u64)> = None;
    let mut best_mask: Option<(u32, u32, u64)> = None;
    collect_largest_image_xobject(
        document,
        resources,
        0,
        &mut HashSet::new(),
        &mut best_color,
        &mut best_mask,
    );
    let (raw_width, raw_height, _) = best_color.or(best_mask)?;
    if info.rotate == 90 || info.rotate == 270 {
        Some((raw_height, raw_width))
    } else {
        Some((raw_width, raw_height))
    }
}

fn collect_largest_image_xobject(
    document: &Document,
    resources: &Object,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
    best_color: &mut Option<(u32, u32, u64)>,
    best_mask: &mut Option<(u32, u32, u64)>,
) {
    let Ok(resources_dict) = resources.as_dict() else {
        return;
    };
    let Some(xobjects) = resources_dict
        .entry(b"XObject")
        .and_then(|value| resolve(document, value))
        .and_then(dict_of)
    else {
        return;
    };
    for (_, xobject) in xobjects.iter() {
        if let Ok(xobject_id) = xobject.as_reference()
            && !visited.insert(xobject_id)
        {
            continue;
        }
        let Some(target) = resolve(document, xobject) else {
            continue;
        };
        let Ok(stream) = target.as_stream() else {
            continue;
        };
        let Some(subtype) = stream.dict.entry(b"Subtype").and_then(name_of) else {
            continue;
        };
        if subtype == b"Image" {
            let width_opt = stream
                .dict
                .entry(b"Width")
                .or_else(|| stream.dict.entry(b"W"))
                .and_then(|val| resolve(document, val))
                .and_then(number_of)
                .map(|num| num.round() as i64)
                .and_then(|num| u32::try_from(num).ok())
                .filter(|&num| num > 0);
            let height_opt = stream
                .dict
                .entry(b"Height")
                .or_else(|| stream.dict.entry(b"H"))
                .and_then(|val| resolve(document, val))
                .and_then(number_of)
                .map(|num| num.round() as i64)
                .and_then(|num| u32::try_from(num).ok())
                .filter(|&num| num > 0);
            let (Some(width), Some(height)) = (width_opt, height_opt) else {
                continue;
            };
            let area = u64::from(width).saturating_mul(u64::from(height));
            let is_mask = stream
                .dict
                .entry(b"ImageMask")
                .and_then(|val| resolve(document, val))
                .and_then(|val| val.as_bool().ok())
                .unwrap_or(false);
            let slot = if is_mask {
                &mut *best_mask
            } else {
                &mut *best_color
            };
            if slot.is_none_or(|(_, _, prev_area)| area > prev_area) {
                *slot = Some((width, height, area));
            }
        } else if subtype == b"Form"
            && depth < MAX_FORM_DEPTH
            && let Some(nested_resources) = stream
                .dict
                .entry(b"Resources")
                .and_then(|nested| resolve(document, nested))
        {
            collect_largest_image_xobject(
                document,
                nested_resources,
                depth + 1,
                visited,
                best_color,
                best_mask,
            );
        }
    }
}

fn resources_declare_font(
    document: &Document,
    resources: &Object,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
) -> bool {
    let Ok(resources_dict) = resources.as_dict() else {
        return false;
    };
    let has_font = resources_dict
        .entry(b"Font")
        .and_then(|font| resolve(document, font))
        .and_then(dict_of)
        .is_some_and(|font_dict| !font_dict.is_empty());
    if has_font {
        return true;
    }
    if depth >= MAX_FORM_DEPTH {
        return false;
    }
    let Some(xobjects) = resources_dict
        .entry(b"XObject")
        .and_then(|value| resolve(document, value))
        .and_then(dict_of)
    else {
        return false;
    };
    xobjects.iter().any(|(_, xobject)| {
        let Some(target) = resolve(document, xobject) else {
            return false;
        };
        // 引用型的 XObject 按对象号防环；直接写在里面的（值本身）不可能成环
        if let Ok(xobject_id) = xobject.as_reference()
            && !visited.insert(xobject_id)
        {
            return false;
        }
        let Ok(stream) = target.as_stream() else {
            return false;
        };
        let is_form = stream
            .dict
            .entry(b"Subtype")
            .and_then(name_of)
            .is_some_and(|subtype| subtype == b"Form");
        is_form
            && stream
                .dict
                .entry(b"Resources")
                .and_then(|nested| resolve(document, nested))
                .is_some_and(|nested| resources_declare_font(document, nested, depth + 1, visited))
    })
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{load, serialize};
    use super::*;

    /// 最小的双页文档：第 2 页挂在带 /Rotate 90 与 /MediaBox 的子页树下
    fn nested_tree() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Resources << /Font << /F1 9 0 R >> >> >>",
            "<< /Length 0 >>\nstream\n\nendstream",
            "<< /Type /Pages /Parent 2 0 R /Kids [6 0 R] /Count 1 /MediaBox [10 20 510 270] /Rotate 90 /Resources << /XObject << /Fm 10 0 R >> >> >>",
            "<< /Type /Page /Parent 5 0 R /Contents 4 0 R >>",
            "<< >>",
            "<< >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F2 9 0 R >> >> /Length 0 >>\nstream\n\nendstream",
        ];
        serialize(&objects)
    }

    #[test]
    fn effective_attributes_follow_inheritance() {
        let document = load(&nested_tree());
        let pages = page_infos(&document).expect("页树");
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].viewing_size(), (300.0, 400.0));
        assert_eq!(pages[0].rotate, 0);
        assert!(pages[0].dict.has(b"MediaBox"));
        // 第 2 页的媒体框与旋转角继承自子页树；横版 + 90° → 观看态是竖的
        assert!(!pages[1].dict.has(b"MediaBox"));
        assert_eq!(pages[1].media_box, Rect::new(10.0, 20.0, 510.0, 270.0));
        assert_eq!(pages[1].crop_box, pages[1].media_box);
        assert_eq!(pages[1].rotate, 90);
        assert_eq!(pages[1].viewing_size(), (250.0, 500.0));
    }

    #[test]
    fn text_detection_sees_inherited_and_form_fonts() {
        let document = load(&nested_tree());
        let pages = page_infos(&document).expect("页树");
        // 第 1 页自己声明字体；第 2 页的字体只出现在继承的表单 XObject 里
        assert!(page_has_font(&document, &pages[0].dict));
        assert!(page_has_font(&document, &pages[1].dict));
    }

    #[test]
    fn plain_pages_have_no_text() {
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> >>",
        ]));
        let pages = page_infos(&document).expect("页树");
        assert!(!page_has_font(&document, &pages[0].dict));
    }

    #[test]
    fn crop_box_is_intersected_with_the_media_box() {
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /CropBox [50 60 250 380] >>",
        ]));
        let page = &page_infos(&document).expect("页树")[0];
        assert_eq!(page.crop_box, Rect::new(50.0, 60.0, 250.0, 380.0));
        assert_eq!(page.viewing_size(), (200.0, 320.0));
    }

    #[test]
    fn missing_boxes_and_types_are_tolerated() {
        // 页面没写 /Type、没写 MediaBox：缺省 Letter；负的旋转角归一
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /Rotate -90 >>",
            "<< /Parent 2 0 R /Contents 4 0 R >>",
            "<< /Length 0 >>\nstream\n\nendstream",
        ]));
        let pages = page_infos(&document).expect("页树");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].media_box, default_media_box());
        assert_eq!(pages[0].rotate, 270);
        assert_eq!(pages[0].viewing_size(), (792.0, 612.0));
    }

    #[test]
    fn broken_boxes_fall_back_to_defaults() {
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 abc] /CropBox [900 900 950 950] >>",
        ]));
        let page = &page_infos(&document).expect("页树")[0];
        // 媒体框坏 → Letter；裁剪框整个落在媒体框外 → 按媒体框算
        assert_eq!(page.media_box, default_media_box());
        assert_eq!(page.crop_box, default_media_box());
    }

    #[test]
    fn a_missing_page_tree_is_an_error() {
        let document = load(&serialize(&["<< /Type /Catalog /Pages 99 0 R >>"]));
        assert!(page_ids(&document).unwrap_err().contains("页树"));
    }

    #[test]
    fn a_cyclic_tree_terminates() {
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 2 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>",
        ]));
        let pages = page_infos(&document).expect("页树");
        assert_eq!(pages.len(), 1);
    }

    #[test]
    fn a_missing_page_object_keeps_its_slot() {
        // 子节点引用的对象不存在：页数不变，页面字典是空的
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 99 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>",
        ]));
        let pages = page_infos(&document).expect("页树");
        assert_eq!(pages.len(), 2);
        assert!(pages[1].dict.is_empty());
        assert_eq!(pages[1].media_box, default_media_box());
    }

    #[test]
    fn primary_image_pixels_picks_largest_raster_and_respects_rotation() {
        let document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /XObject << /Thumb 5 0 R /Scan 6 0 R >> >> >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Rotate 90 /Resources << /XObject << /FormWrap 7 0 R >> >> >>",
            "<< /Type /XObject /Subtype /Image /Width 120 /Height 80 /Length 0 >>\nstream\n\nendstream",
            "<< /Type /XObject /Subtype /Image /Width 2480 /Height 3508 /Length 0 >>\nstream\n\nendstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 595 842] /Resources << /XObject << /Nested 6 0 R >> >> /Length 0 >>\nstream\n\nendstream",
        ]));
        let infos = page_infos(&document).expect("页树");
        assert_eq!(
            page_primary_image_pixels(&document, &infos[0]),
            Some((2480, 3508)),
            "应选面积最大的主扫描图而非小缩略图"
        );
        assert_eq!(
            page_primary_image_pixels(&document, &infos[1]),
            Some((3508, 2480)),
            "嵌套在 Form XObject 内且带 /Rotate 90 的页应按观看态对调像素宽高"
        );
    }
}
