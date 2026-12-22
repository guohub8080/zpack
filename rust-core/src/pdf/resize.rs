//! 页面尺寸统一：各页大小不一（扫描件、图片型 PDF）时统一到纸型或自定义尺寸，内容按页等比缩放、居中。
//!
//! 几何照业界通行的做法：在目标框里等比放到刚好装下、居中；不强制方向时横页保横（目标的宽高对调）；
//! 纸型带 L / P 尾缀时强制方向，方向相反的内容转 90° 放进去。页面原有的 `/Rotate` 折算进内容
//! （产物不再带旋转），标注的 `/Rect` `/QuadPoints` 跟着同一矩阵变换。
//! 原内容流不动——只在前后各垫一小段 `q … cm` 与 `Q`，不重新编码。
//! 页面看得到的那一块是裁剪框与媒体框的交集（阅读器、pdfinfo 都按它算）：只把它放大填进新页面，
//! 新页面留白的地方裁掉——原内容流里画到框外面的东西（本来被页面框挡着）不能跟着露出来。

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use super::accessor::array_of;

use crate::archive::EngineError;
use crate::contract::json::Json;

use super::pages::{self, PageInfo, Rect};
use super::spec::{self, PageSize};
use super::{Logf, ensure_pages_complete, file_size, load_to_rewrite, page_infos, resolve_pages};

/// 内容流里矩阵数字保留的小数位
const MATRIX_DECIMALS: usize = 5;

/// 判断「内容铺满了没有」的容差（pt）
const FIT_EPSILON: f64 = 1e-6;

/// 仿射矩阵，PDF 的 `a b c d e f cm`：x' = a·x + c·y + e，y' = b·x + d·y + f
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    fn translation(dx: f64, dy: f64) -> Self {
        Self {
            e: dx,
            f: dy,
            ..Self::IDENTITY
        }
    }

    fn uniform_scale(factor: f64) -> Self {
        Self {
            a: factor,
            d: factor,
            ..Self::IDENTITY
        }
    }

    /// 顺时针转 90°（PDF 坐标系 y 轴向上，顺时针是负角）
    fn clockwise_quarter() -> Self {
        Self {
            a: 0.0,
            b: -1.0,
            c: 1.0,
            d: 0.0,
            e: 0.0,
            f: 0.0,
        }
    }

    /// 逆时针转 90°
    fn counterclockwise_quarter() -> Self {
        Self {
            a: 0.0,
            b: 1.0,
            c: -1.0,
            d: 0.0,
            e: 0.0,
            f: 0.0,
        }
    }

    fn half_turn() -> Self {
        Self {
            a: -1.0,
            d: -1.0,
            ..Self::IDENTITY
        }
    }

    /// 先应用自己，再应用 `next`
    fn then(self, next: Affine) -> Affine {
        Affine {
            a: next.a * self.a + next.c * self.b,
            b: next.b * self.a + next.d * self.b,
            c: next.a * self.c + next.c * self.d,
            d: next.b * self.c + next.d * self.d,
            e: next.a * self.e + next.c * self.f + next.e,
            f: next.b * self.e + next.d * self.f + next.f,
        }
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// 内容流里的写法：五位小数，去掉尾零；负零写成 0
    fn content_stream_text(self) -> String {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .iter()
            .map(|number| format_matrix_number(*number))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn format_matrix_number(number: f64) -> String {
    let text = format!("{number:.MATRIX_DECIMALS$}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-0" {
        "0".to_string()
    } else {
        text.to_string()
    }
}

/// 等比放进目标框的结果：内容（转正之后）占的宽高、在新页面里的左下角、有没有转 90°
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    width: f64,
    height: f64,
    dx: f64,
    dy: f64,
    turned: bool,
}

/// 把源（宽 × 高）等比放进目标框：刚好装下、居中。`allow_turn` 为真且方向相反时把内容转 90°
fn best_fit(
    source_width: f64,
    source_height: f64,
    target_width: f64,
    target_height: f64,
    allow_turn: bool,
) -> Fit {
    let aspect = source_width / source_height;
    let scaled_height = |width: f64| width / aspect;
    let scaled_width = |height: f64| height * aspect;
    let fit = |width, height, dx, dy, turned| Fit {
        width,
        height,
        dx,
        dy,
        turned,
    };
    let target_aspect = target_width / target_height;
    if source_width > source_height {
        if target_width > target_height {
            // 谁更「扁」谁贴边
            if aspect > target_aspect {
                let width = target_width;
                let height = scaled_height(width);
                fit(width, height, 0.0, (target_height - height) / 2.0, false)
            } else {
                let height = target_height;
                let width = scaled_width(height);
                fit(width, height, (target_width - width) / 2.0, 0.0, false)
            }
        } else if allow_turn {
            // 转了 90° 之后源的高成了宽：比值取倒数
            if 1.0 / aspect < target_aspect {
                let width = target_height;
                let height = scaled_height(width);
                fit(width, height, (target_width - height) / 2.0, 0.0, true)
            } else {
                let height = target_width;
                let width = scaled_width(height);
                fit(width, height, 0.0, (target_height - width) / 2.0, true)
            }
        } else {
            let width = target_width;
            let height = scaled_height(width);
            fit(width, height, 0.0, (target_height - height) / 2.0, false)
        }
    } else if source_height > source_width {
        if target_height > target_width {
            if aspect < target_aspect {
                let height = target_height;
                let width = scaled_width(height);
                fit(width, height, (target_width - width) / 2.0, 0.0, false)
            } else {
                let width = target_width;
                let height = scaled_height(width);
                fit(width, height, 0.0, (target_height - height) / 2.0, false)
            }
        } else if allow_turn {
            if 1.0 / aspect > target_aspect {
                let height = target_width;
                let width = scaled_width(height);
                fit(width, height, 0.0, (target_height - width) / 2.0, true)
            } else {
                let width = target_height;
                let height = scaled_height(width);
                fit(width, height, (target_width - height) / 2.0, 0.0, true)
            }
        } else {
            let height = target_height;
            let width = scaled_width(height);
            fit(width, height, (target_width - width) / 2.0, 0.0, false)
        }
    } else if target_height > target_width {
        // 正方形的源
        let width = target_width;
        fit(
            width,
            width,
            0.0,
            target_height / 2.0 - scaled_height(width) / 2.0,
            false,
        )
    } else {
        let height = target_height;
        fit(
            height,
            height,
            target_width / 2.0 - scaled_width(height) / 2.0,
            0.0,
            false,
        )
    }
}

/// 观看态的源框（转了 90° / 270° 的页宽高对调，原点不动），与把内容折算成观看态的矩阵。
/// 这个矩阵先把裁剪框的左下角挪到原点，再折算显示旋转；原点本来就在 (0, 0) 又没转的页是单位矩阵
fn source_geometry(source: Rect, rotate: i64) -> (Rect, Affine) {
    let mut view = source;
    if rotate == 90 || rotate == 270 {
        view.right = source.left + source.height();
        view.top = source.bottom + source.width();
    }
    let to_origin = Affine::translation(-source.left, -source.bottom);
    let normal = match rotate {
        90 => to_origin
            .then(Affine::clockwise_quarter())
            .then(Affine::translation(0.0, view.height())),
        180 => to_origin
            .then(Affine::half_turn())
            .then(Affine::translation(view.width(), view.height())),
        270 => to_origin
            .then(Affine::counterclockwise_quarter())
            .then(Affine::translation(view.width(), 0.0)),
        _ => to_origin,
    };
    (view, normal)
}

/// 目标框怎么摆：新页面的框，以及把「折算成观看态的内容」放进新页面的矩阵
fn placement(view: Rect, target: &PageSize) -> (Rect, Affine) {
    let mut target_width = target.width_pt;
    let mut target_height = target.height_pt;
    let source_landscape = view.width() > view.height();
    let source_portrait = view.height() > view.width();
    let target_landscape = target_width > target_height;
    let target_portrait = target_height > target_width;
    // 不强制方向：方向相反时横页保横——目标的宽高对调
    if !target.enforce_orientation
        && ((source_portrait && target_landscape) || (source_landscape && target_portrait))
    {
        std::mem::swap(&mut target_width, &mut target_height);
    }
    let fit = best_fit(
        view.width(),
        view.height(),
        target_width,
        target_height,
        target.enforce_orientation,
    );
    let scale = fit.width / view.width();
    // 转了 90° 的内容先是倒着落在原点左边的，往右挪回来
    let dx = if fit.turned {
        fit.dx + fit.height
    } else {
        fit.dx
    };
    let turn = if fit.turned {
        Affine::counterclockwise_quarter()
    } else {
        Affine::IDENTITY
    };
    // 先缩放、再转、最后平移到位——平移放在前面会被缩放放大
    let transform = Affine::uniform_scale(scale)
        .then(turn)
        .then(Affine::translation(dx + view.left, fit.dy + view.bottom));
    let page_box = Rect {
        left: view.left,
        bottom: view.bottom,
        right: view.left + target_width,
        top: view.bottom + target_height,
    };
    (page_box, transform)
}

/// 点列（x y 交替的数组）整体过一个矩阵
fn transform_point_array(document: &Document, array: &Object, transform: Affine) -> Option<Object> {
    let items = array_of(super::pages::resolve(document, array)?)?;
    if items.len() % 2 != 0 || items.is_empty() {
        return None;
    }
    let mut moved = Vec::with_capacity(items.len());
    for pair in items.chunks(2) {
        let x = super::pages::number_of(super::pages::resolve(document, &pair[0])?)?;
        let y = super::pages::number_of(super::pages::resolve(document, &pair[1])?)?;
        let (x, y) = transform.apply(x, y);
        moved.push(Object::from(x));
        moved.push(Object::from(y));
    }
    Some(Object::Array(moved))
}

/// 矩形的四个角过同一个矩阵，取包住它们的最小矩形
fn transformed_rect(document: &Document, rect: &Object, transform: Affine) -> Option<Object> {
    let rect = super::pages::rect_of(document, rect)?;
    let corners = [
        (rect.left, rect.bottom),
        (rect.right, rect.bottom),
        (rect.right, rect.top),
        (rect.left, rect.top),
    ];
    let moved: Vec<(f64, f64)> = corners
        .iter()
        .map(|(x, y)| transform.apply(*x, *y))
        .collect();
    let min_x = moved.iter().map(|(x, _)| *x).fold(f64::INFINITY, f64::min);
    let max_x = moved
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = moved.iter().map(|(_, y)| *y).fold(f64::INFINITY, f64::min);
    let max_y = moved
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, f64::max);
    Some(Rect::new(min_x, min_y, max_x, max_y).to_object())
}

/// 页面上的标注跟着内容走：`/Rect` 与 `/QuadPoints` 过同一个矩阵
fn transform_annotations(document: &mut Document, page_id: ObjectId, transform: Affine) {
    let Some((array_id, annotations)) = super::dests::page_annotations(document, page_id) else {
        return;
    };
    let mut items = annotations;
    for annotation in &mut items {
        match annotation {
            // 间接引用的标注：读出来改完再写回它自己的对象
            Object::Reference(annotation_id) => {
                let Ok(mut annotation_dict) = document.get_dictionary(*annotation_id).cloned()
                else {
                    continue;
                };
                transform_annotation(document, &mut annotation_dict, transform);
                if let Ok(slot) = document.get_object_mut(*annotation_id) {
                    *slot = Object::Dictionary(annotation_dict);
                }
            }
            Object::Dictionary(annotation_dict) => {
                transform_annotation(document, annotation_dict, transform);
            }
            _ => {}
        }
    }
    let _ = super::dests::set_page_annotations(document, page_id, array_id, items);
}

fn transform_annotation(document: &Document, annotation: &mut Dictionary, transform: Affine) {
    if let Ok(rect) = annotation.get(b"Rect")
        && let Some(moved) = transformed_rect(document, rect, transform)
    {
        annotation.set("Rect", moved);
    }
    if let Ok(points) = annotation.get(b"QuadPoints")
        && let Some(moved) = transform_point_array(document, points, transform)
    {
        annotation.set("QuadPoints", moved);
    }
}

/// 统一页面的结果（信封 data 载荷）
#[derive(Debug, Clone)]
pub struct ResizeReport {
    pub input: String,
    pub output: String,
    pub size_spec: String,
    /// 目标尺寸（pt）：纸型按它的缺省方向（带 L / P 尾缀的按尾缀），自定义尺寸照给
    pub width_pt: f64,
    pub height_pt: f64,
    /// 空规格 = 全部页（不出现在 JSON 里）
    pub pages_spec: String,
    /// 实际处理的页码
    pub pages: Vec<i64>,
    pub page_count: usize,
    pub total_pages: usize,
    pub size_bytes: i64,
}

impl ResizeReport {
    /// `data` 载荷
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("size_spec", Json::str(self.size_spec.clone())),
            ("width_pt", Json::Float(self.width_pt)),
            ("height_pt", Json::Float(self.height_pt)),
        ];
        if !self.pages_spec.is_empty() {
            fields.push(("pages_spec", Json::str(self.pages_spec.clone())));
        }
        fields.extend([
            (
                "pages",
                Json::Array(self.pages.iter().map(|page| Json::Int(*page)).collect()),
            ),
            ("page_count", Json::Int(self.page_count as i64)),
            ("total_pages", Json::Int(self.total_pages as i64)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ]);
        Json::object(fields)
    }
}

/// 统一页面尺寸（`pages_spec` 空 = 全部页；内容按页缩放——横页最佳适配）。
/// 文档型（任一选中页声明了字体）默认拦截：几何缩放文字不是 Word 式重排；`force` 放行
pub fn resize(
    input: &str,
    size_spec: &str,
    pages_spec: &str,
    output: &str,
    force: bool,
    password: &str,
    logf: Logf<'_>,
) -> Result<ResizeReport, EngineError> {
    let target = spec::parse_page_size_spec(size_spec)?;
    let mut document = load_to_rewrite(input, password, logf)?;
    let infos = page_infos(&document)?;
    let selected = resolve_pages(pages_spec, infos.len(), logf)?;
    // 文档型拦截——只看选中页（混合型 PDF 可用 --pages 圈住图片页避开文字页）
    let text_pages: Vec<i64> = selected
        .iter()
        .copied()
        .filter(|page_number| {
            pages::page_has_font(&document, &infos[(*page_number - 1) as usize].dict)
        })
        .collect();
    if !text_pages.is_empty() {
        let page_list = spec::format_page_list(&text_pages);
        if !force {
            return Err(EngineError::Message(format!(
                "选中页中第 {page_list} 页含文字（共 {} 页文档页）——resize 会几何缩放文字（字号缩放非 Word 式重排）；缩小 --pages 范围避开文字页（pdf info --all-pages 查逐页标注）或 --force 明示放行",
                text_pages.len()
            )));
        }
        logf(format!(
            "--force：第 {page_list} 页为文字页，按几何缩放放行——文字将等比缩放不重排"
        ));
    }
    ensure_pages_complete(&document, &infos, &selected)?;
    for page_number in &selected {
        resize_page(
            &mut document,
            &infos[(*page_number - 1) as usize],
            &target,
            *page_number,
        )?;
    }
    super::write::save_document(&mut document, output)?;
    Ok(ResizeReport {
        input: input.to_string(),
        output: output.to_string(),
        size_spec: size_spec.to_string(),
        width_pt: target.width_pt,
        height_pt: target.height_pt,
        pages_spec: pages_spec.to_string(),
        page_count: selected.len(),
        pages: selected,
        total_pages: infos.len(),
        size_bytes: file_size(output),
    })
}

fn resize_page(
    document: &mut Document,
    info: &PageInfo,
    target: &PageSize,
    page_number: i64,
) -> Result<(), EngineError> {
    let (view, normal) = source_geometry(info.crop_box, info.rotate);
    if !(view.width() > 0.0 && view.height() > 0.0) {
        return Err(EngineError::Message(format!(
            "第 {page_number} 页的尺寸是 0，没法缩放"
        )));
    }
    let (page_box, placement_transform) = placement(view, target);
    let total = normal.then(placement_transform);
    let content_ids = document.get_page_contents(info.id);
    // 内容没有铺满新页面（一边留白）：裁到看得到的那一块。铺满的时候框外的东西本来就落在页面外面
    let content_width = view.width() * placement_transform.a;
    let content_height = view.height() * placement_transform.d;
    let has_margins = content_width < page_box.width() - FIT_EPSILON
        || content_height < page_box.height() - FIT_EPSILON;
    // 内容流里后写的矩阵先起作用：摆放矩阵写在最前面，裁剪框跟着它落在摆放之后的位置上；
    // 折算矩阵写在裁剪框后面——只管原内容（写在裁剪框前面的话，裁剪框会被再折算一次，裁偏）
    let mut prefix = format!("q {} cm ", placement_transform.content_stream_text());
    let mut suffix = String::from(" Q");
    if has_margins {
        // 折算之后看得到的那一块的左下角在原点
        prefix.push_str(&format!(
            "0 0 {} {} re W n ",
            format_matrix_number(view.width()),
            format_matrix_number(view.height())
        ));
    }
    // 原点就在 (0, 0) 又没转的页：不用垫折算矩阵
    if normal != Affine::IDENTITY {
        prefix.push_str(&format!("q {} cm ", normal.content_stream_text()));
        suffix.insert_str(0, " Q");
    }
    let stream =
        |content: String| Object::Stream(Stream::new(Dictionary::new(), content.into_bytes()));
    let prefix_id = document.add_object(stream(prefix));
    let suffix_id = document.add_object(stream(suffix));
    let mut contents = vec![Object::Reference(prefix_id)];
    contents.extend(content_ids.iter().copied().map(Object::Reference));
    contents.push(Object::Reference(suffix_id));
    let mut page_dict = document
        .get_dictionary(info.id)
        .cloned()
        .map_err(|_| EngineError::Message(format!("第 {page_number} 页的页面字典读不出来")))?;
    page_dict.set("Contents", Object::Array(contents));
    page_dict.set("MediaBox", page_box.to_object());
    // 旋转已经折算进内容，页面上明写 0：角度可能写在上层的页树节点上，
    // 把自己的 /Rotate 去掉等于回到继承值，页面会再转一次
    page_dict.set("Rotate", Object::Integer(0));
    // 裁剪框 / 出血框这些跟着媒体框走的框不再需要：自己写的去掉；
    // 祖先节点上有的用新的媒体框盖住，否则旧的框会把放大后的页面裁掉一块
    for key in [
        b"CropBox".as_slice(),
        b"BleedBox".as_slice(),
        b"TrimBox".as_slice(),
        b"ArtBox".as_slice(),
    ] {
        page_dict.remove(key);
        if pages::inherited_attribute(document, &page_dict, key)
            .is_some_and(|value| !value.is_null())
        {
            page_dict.set(key, page_box.to_object());
        }
    }
    *document
        .get_object_mut(info.id)
        .map_err(|_| EngineError::Message(format!("第 {page_number} 页的页面对象读不出来")))? =
        Object::Dictionary(page_dict);
    transform_annotations(document, info.id, total);
    Ok(())
}

/// 单页观看态左右镜像（沿页面中心竖轴水平翻转）：
/// 折算原有 `/Rotate` 进内容流，再在前后包裹 `q -1 0 0 1 right bottom cm` 与 `Q`，
/// 原内容流字节不重编码，标注 `/Rect` 与 `/QuadPoints` 同步镜像。
pub(super) fn mirror_page(
    document: &mut Document,
    info: &PageInfo,
    page_number: i64,
) -> Result<(), EngineError> {
    let (view, normal) = source_geometry(info.crop_box, info.rotate);
    if !(view.width() > 0.0 && view.height() > 0.0) {
        return Err(EngineError::Message(format!(
            "第 {page_number} 页的尺寸是 0，没法镜像"
        )));
    }
    let mirror_transform = Affine {
        a: -1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: view.right,
        f: view.bottom,
    };
    let total = normal.then(mirror_transform);
    let content_ids = document.get_page_contents(info.id);
    let mut prefix = format!("q {} cm ", mirror_transform.content_stream_text());
    let mut suffix = String::from(" Q");
    if info.crop_box != info.media_box {
        prefix.push_str(&format!(
            "0 0 {} {} re W n ",
            format_matrix_number(view.width()),
            format_matrix_number(view.height())
        ));
    }
    if normal != Affine::IDENTITY {
        prefix.push_str(&format!("q {} cm ", normal.content_stream_text()));
        suffix.insert_str(0, " Q");
    }
    let stream =
        |content: String| Object::Stream(Stream::new(Dictionary::new(), content.into_bytes()));
    let prefix_id = document.add_object(stream(prefix));
    let suffix_id = document.add_object(stream(suffix));
    let mut contents = vec![Object::Reference(prefix_id)];
    contents.extend(content_ids.iter().copied().map(Object::Reference));
    contents.push(Object::Reference(suffix_id));
    let mut page_dict = document
        .get_dictionary(info.id)
        .cloned()
        .map_err(|_| EngineError::Message(format!("第 {page_number} 页的页面字典读不出来")))?;
    page_dict.set("Contents", Object::Array(contents));
    page_dict.set("MediaBox", view.to_object());
    page_dict.set("Rotate", Object::Integer(0));
    for key in [
        b"CropBox".as_slice(),
        b"BleedBox".as_slice(),
        b"TrimBox".as_slice(),
        b"ArtBox".as_slice(),
    ] {
        page_dict.remove(key);
        if pages::inherited_attribute(document, &page_dict, key)
            .is_some_and(|value| !value.is_null())
        {
            page_dict.set(key, view.to_object());
        }
    }
    *document
        .get_object_mut(info.id)
        .map_err(|_| EngineError::Message(format!("第 {page_number} 页的页面对象读不出来")))? =
        Object::Dictionary(page_dict);
    transform_annotations(document, info.id, total);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{load, serialize};
    use super::*;

    fn assert_close(actual: f64, expected: f64, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "{what}: {actual} ≠ {expected}"
        );
    }

    #[test]
    fn affine_composes_in_application_order() {
        // 先平移 (1, 2)，再放大 3 倍：(0, 0) → (3, 6)
        let matrix = Affine::translation(1.0, 2.0).then(Affine::uniform_scale(3.0));
        let (x, y) = matrix.apply(0.0, 0.0);
        assert_close(x, 3.0, "x");
        assert_close(y, 6.0, "y");
        // 顺时针 90°：(1, 0) 落到 (0, −1)；逆时针 90°：(1, 0) 落到 (0, 1)
        let (x, y) = Affine::clockwise_quarter().apply(1.0, 0.0);
        assert_close(x, 0.0, "x");
        assert_close(y, -1.0, "y");
        let (x, y) = Affine::counterclockwise_quarter().apply(1.0, 0.0);
        assert_close(x, 0.0, "x");
        assert_close(y, 1.0, "y");
    }

    #[test]
    fn matrix_text_is_compact() {
        let matrix = Affine {
            a: 1.5,
            b: -0.0,
            c: 0.0,
            d: 0.5,
            e: 12.0,
            f: -3.25,
        };
        assert_eq!(matrix.content_stream_text(), "1.5 0 0 0.5 12 -3.25");
    }

    #[test]
    fn fit_keeps_orientation_unless_enforced() {
        // 横页 500×250 放进横版 842×595：源更扁 → 贴宽，上下留白
        let fit = best_fit(500.0, 250.0, 842.0, 595.0, false);
        assert!(!fit.turned);
        assert_close(fit.width, 842.0, "宽");
        assert_close(fit.height, 421.0, "高");
        assert_close(fit.dx, 0.0, "dx");
        assert_close(fit.dy, 87.0, "dy");

        // 同一张横页放进竖版 595×842、强制方向：内容转 90°，贴高、左右留白
        let fit = best_fit(500.0, 250.0, 595.0, 842.0, true);
        assert!(fit.turned);
        assert_close(fit.width, 842.0, "宽");
        assert_close(fit.height, 421.0, "高");
        assert_close(fit.dx, 87.0, "dx");
        assert_close(fit.dy, 0.0, "dy");

        // 不强制方向时同一张横页放进竖版：贴宽，上下大片留白
        let fit = best_fit(500.0, 250.0, 595.0, 842.0, false);
        assert!(!fit.turned);
        assert_close(fit.width, 595.0, "宽");
        assert_close(fit.height, 297.5, "高");
        assert_close(fit.dy, (842.0 - 297.5) / 2.0, "dy");

        // 竖页 300×400（比值 0.75）放进 595×842（比值 ≈ 0.707）：源更「方」→ 贴宽
        let fit = best_fit(300.0, 400.0, 595.0, 842.0, false);
        assert_close(fit.width, 595.0, "宽");
        assert_close(fit.height, 595.0 / 0.75, "高");
        assert_close(fit.dx, 0.0, "dx");
        assert_close(fit.dy, (842.0 - 595.0 / 0.75) / 2.0, "dy");

        // 正方形的源放进竖版：边长 = 目标宽，上下居中
        let fit = best_fit(100.0, 100.0, 595.0, 842.0, false);
        assert_close(fit.width, 595.0, "宽");
        assert_close(fit.height, 595.0, "高");
        assert_close(fit.dy, (842.0 - 595.0) / 2.0, "dy");
    }

    #[test]
    fn source_geometry_bakes_rotation() {
        let source = Rect::new(0.0, 0.0, 300.0, 400.0);
        // /Rotate 90（顺时针）：观看态 400×300；原左下角是观看态的左上角，原左上角是右上角
        let (view, normal) = source_geometry(source, 90);
        assert_eq!(view, Rect::new(0.0, 0.0, 400.0, 300.0));
        assert_eq!(normal.apply(0.0, 0.0), (0.0, 300.0));
        assert_eq!(normal.apply(0.0, 400.0), (400.0, 300.0));
        assert_eq!(normal.apply(300.0, 0.0), (0.0, 0.0));
        assert_eq!(normal.apply(300.0, 400.0), (400.0, 0.0));
        // /Rotate 270（逆时针 90°）：原右上角是观看态的左上角
        let (view, normal) = source_geometry(source, 270);
        assert_eq!(view, Rect::new(0.0, 0.0, 400.0, 300.0));
        assert_eq!(normal.apply(300.0, 400.0), (0.0, 300.0));
        assert_eq!(normal.apply(0.0, 400.0), (0.0, 0.0));
        assert_eq!(normal.apply(300.0, 0.0), (400.0, 300.0));
        // /Rotate 180：对角互换；原点不为 0 的裁剪框同样折算
        let (_, normal) = source_geometry(Rect::new(10.0, 20.0, 310.0, 420.0), 180);
        assert_eq!(normal.apply(10.0, 20.0), (300.0, 400.0));
        assert_eq!(normal.apply(310.0, 420.0), (0.0, 0.0));
        // 不转、原点在 (0, 0) 的页：单位矩阵；原点不在 (0, 0) 的只是平移
        assert_eq!(source_geometry(source, 0).1, Affine::IDENTITY);
        assert_eq!(
            source_geometry(Rect::new(10.0, 20.0, 310.0, 420.0), 0)
                .1
                .apply(10.0, 20.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn placement_keeps_landscape_pages_landscape() {
        let view = Rect::new(0.0, 0.0, 500.0, 250.0);
        let target = PageSize {
            width_pt: 595.0,
            height_pt: 842.0,
            enforce_orientation: false,
        };
        // 不带尾缀的 a4：横页保横——新页面是横版 A4（842×595），内容贴宽、上下各留 87
        let (page_box, transform) = placement(view, &target);
        assert_eq!(page_box, Rect::new(0.0, 0.0, 842.0, 595.0));
        assert_eq!(transform.apply(0.0, 0.0), (0.0, 87.0));
        let (x, y) = transform.apply(500.0, 250.0);
        assert_close(x, 842.0, "右上角 x");
        assert_close(y, 508.0, "右上角 y");
        // 原点不为 0 的页：新页面的原点跟着走——折算矩阵把左下角挪到原点，放置矩阵再挪回去
        let shifted = Rect::new(10.0, 20.0, 510.0, 270.0);
        let normal = source_geometry(shifted, 0).1;
        let (page_box, transform) = placement(shifted, &target);
        assert_eq!(page_box, Rect::new(10.0, 20.0, 852.0, 615.0));
        assert_eq!(normal.then(transform).apply(10.0, 20.0), (10.0, 107.0));
    }

    #[test]
    fn placement_turns_content_for_enforced_orientation() {
        // 横页 500×250 放进竖版 55×99（a4p 这种强制方向的）：转 90°，贴高、左右各留 2.75
        let view = Rect::new(0.0, 0.0, 500.0, 250.0);
        let target = PageSize {
            width_pt: 55.0,
            height_pt: 99.0,
            enforce_orientation: true,
        };
        let (page_box, transform) = placement(view, &target);
        assert_eq!(page_box, Rect::new(0.0, 0.0, 55.0, 99.0));
        // 逆时针转 90°：原左上角 (0, 250) 落到左下角
        let (x, y) = transform.apply(0.0, 250.0);
        assert_close(x, 2.75, "x");
        assert_close(y, 0.0, "y");
        let (x, y) = transform.apply(500.0, 250.0);
        assert_close(x, 2.75, "x");
        assert_close(y, 99.0, "y");
        // 方向本来就一致（竖页进竖版）：不转
        let (_, transform) = placement(Rect::new(0.0, 0.0, 250.0, 500.0), &target);
        assert_eq!(transform.b, 0.0);
    }

    /// 三页文档：300×400 / 500×250（横）/ 200×900，第 1 页带一个链接注释与一个 /Rotate 90 的兄弟页
    fn mixed_document() -> Document {
        // 对象号 = 下标 + 1：三页 300×400 / 500×250（横）/ 200×900 带 /Rotate 90，第 1 页带一条命名目的地链接。
        // 命名目的地的键是 PDF 名称——字典的键写成字符串，lopdf 解析不了这个对象，整个目录就没了
        let mut bodies = ["<< >>"; 10];
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R /Dests << /target [5 0 R /Fit] >> >>";
        bodies[1] = "<< /Type /Pages /Kids [3 0 R 5 0 R 8 0 R] /Count 3 >>";
        bodies[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Annots [10 0 R] /Resources << >> >>";
        bodies[3] = "<< /Length 0 >>\nstream\n\nendstream";
        bodies[4] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 250] /Contents 6 0 R /Resources << >> >>";
        bodies[5] = "<< /Length 0 >>\nstream\n\nendstream";
        bodies[7] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 900] /Rotate 90 /Contents 9 0 R /Resources << >> >>";
        bodies[8] = "<< /Length 0 >>\nstream\n\nendstream";
        bodies[9] = "<< /Type /Annot /Subtype /Link /Rect [10 380 290 395] /Dest /target >>";
        load(&serialize(&bodies))
    }

    fn page_dict(document: &Document, page_number: usize) -> &Dictionary {
        document
            .get_dictionary(super::super::pages::page_ids(document).expect("页树")[page_number - 1])
            .expect("页面")
    }

    fn media_box(document: &Document, page_number: usize) -> Rect {
        pages::rect_of(
            document,
            page_dict(document, page_number)
                .get(b"MediaBox")
                .expect("媒体框"),
        )
        .expect("矩形")
    }

    /// 页面内容流拼起来的文本
    fn content_text(document: &Document, page_number: usize) -> String {
        String::from_utf8_lossy(&document.get_page_content(
            super::super::pages::page_ids(document).expect("页树")[page_number - 1],
        ))
        .to_string()
    }

    #[test]
    fn resize_unifies_pages_and_bakes_rotation() {
        let mut document = mixed_document();
        let infos = pages::page_infos(&document).expect("页树");
        let a4 = spec::parse_page_size_spec("a4").expect("纸型");
        for info in &infos {
            resize_page(&mut document, info, &a4, 1).expect("缩放");
        }
        // 竖页 → A4 竖版；横页保横 → A4 横版；带 /Rotate 90 的 200×900（观看态 900×200）→ 横版，旋转折算进内容
        assert_eq!(media_box(&document, 1), Rect::new(0.0, 0.0, 595.0, 842.0));
        assert_eq!(media_box(&document, 2), Rect::new(0.0, 0.0, 842.0, 595.0));
        assert_eq!(media_box(&document, 3), Rect::new(0.0, 0.0, 842.0, 595.0));
        // 旋转折算进内容之后页面上明写 0
        assert_eq!(
            page_dict(&document, 3).get(b"Rotate").ok(),
            Some(&Object::Integer(0))
        );
        // 内容流前后各垫一段，原内容夹在中间；上下留白，所以裁到看得到的那一块
        let first_page = content_text(&document, 1);
        assert!(
            first_page.starts_with("q 1.98333 0 0 1.98333 0 24.33333 cm 0 0 300 400 re W n "),
            "{first_page}"
        );
        assert!(first_page.trim_end().ends_with("Q"), "{first_page}");
        // 转过 90° 的页多一层把内容折算成观看态的矩阵
        let rotated_page = content_text(&document, 3);
        assert!(
            rotated_page.starts_with(
                "q 0.93556 0 0 0.93556 0 203.94444 cm 0 0 900 200 re W n q 0 -1 1 0 0 200 cm "
            ),
            "{rotated_page}"
        );
        assert!(rotated_page.trim_end().ends_with("Q Q"), "{rotated_page}");
        // 链接注释跟着等比缩放：/Rect [10 380 290 395] → 左下角 (10·s, 380·s + 24.33)、右上角 (290·s, 395·s + 24.33)
        let scale = 595.0 / 300.0;
        let offset = (842.0 - 595.0 / 0.75) / 2.0;
        let annot_rect = pages::rect_of(&document, &load_annot_rect(&document, 10)).expect("矩形");
        assert_close(annot_rect.left, 10.0 * scale, "左");
        assert_close(annot_rect.bottom, 380.0 * scale + offset, "下");
        assert_close(annot_rect.right, 290.0 * scale, "右");
        assert_close(annot_rect.top, 395.0 * scale + offset, "上");
    }

    /// 角度与裁剪框都可能写在上层的页树节点上：折算之后页面上要明写盖住祖先的值，
    /// 否则去掉自己的那一项等于回到继承值
    #[test]
    fn resize_overrides_inherited_rotation_and_boxes() {
        let mut document = load(&serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>",
            // 第 1 页的上层节点：/Rotate 180
            "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 /Rotate 180 >>",
            "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 300 400] /CropBox [40 60 260 340] /Resources << >> /Contents 7 0 R >>",
            // 第 2 页的上层节点：媒体框与裁剪框都由它继承
            "<< /Type /Pages /Parent 2 0 R /Kids [6 0 R] /Count 1 /MediaBox [0 0 300 400] /CropBox [0 0 150 400] /Resources << >> >>",
            "<< /Type /Page /Parent 5 0 R /Contents 7 0 R >>",
            "<< /Length 4 >>\nstream\n0 0 m\nendstream",
        ]));
        let infos = pages::page_infos(&document).expect("页树");
        let a4 = spec::parse_page_size_spec("a4").expect("纸型");
        for (idx, info) in infos.iter().enumerate() {
            resize_page(&mut document, info, &a4, idx as i64 + 1).expect("缩放");
        }
        let first = page_dict(&document, 1);
        assert_eq!(first.get(b"Rotate").ok(), Some(&Object::Integer(0)));
        assert_eq!(
            pages::rect_of(&document, first.get(b"MediaBox").expect("媒体框")),
            Some(Rect::new(40.0, 60.0, 635.0, 902.0))
        );
        // 自己的裁剪框去掉了，祖先节点上没有裁剪框：页面上不再有
        assert!(first.get(b"CropBox").is_err());
        assert!(
            content_text(&document, 1).starts_with(
                "q 2.70455 0 0 2.70455 40 102.36364 cm 0 0 220 280 re W n q -1 0 0 -1 260 340 cm "
            ),
            "{}",
            content_text(&document, 1)
        );
        let second = page_dict(&document, 2);
        assert_eq!(second.get(b"Rotate").ok(), Some(&Object::Integer(0)));
        assert_eq!(
            pages::rect_of(&document, second.get(b"MediaBox").expect("媒体框")),
            Some(Rect::new(0.0, 0.0, 595.0, 842.0))
        );
        // 祖先节点上有裁剪框：页面上用新的媒体框盖住它
        assert_eq!(
            pages::rect_of(&document, second.get(b"CropBox").expect("裁剪框")),
            Some(Rect::new(0.0, 0.0, 595.0, 842.0))
        );
        assert!(
            content_text(&document, 2)
                .starts_with("q 2.105 0 0 2.105 139.625 0 cm 0 0 150 400 re W n "),
            "{}",
            content_text(&document, 2)
        );
    }

    fn load_annot_rect(document: &Document, object_number: u32) -> Object {
        document
            .get_dictionary((object_number, 0))
            .expect("注释")
            .get(b"Rect")
            .expect("矩形")
            .clone()
    }

    #[test]
    fn resize_reports_and_guards() {
        let dir = std::env::temp_dir().join(format!("zpack-pdf-resize-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let input = dir.join("mixed.pdf");
        std::fs::write(&input, serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Resources << >> >>",
            "<< /Length 0 >>\nstream\n\nendstream",
        ]))
        .expect("写夹具");
        let input_text = input.to_string_lossy().to_string();
        let output = dir.join("out.pdf");
        let output_text = output.to_string_lossy().to_string();
        let quiet = |_: String| {};
        let report = resize(&input_text, "a4", "", &output_text, false, "", &quiet).expect("缩放");
        assert_eq!(report.width_pt, 595.0);
        assert_eq!(report.pages, vec![1]);
        assert!(output.is_file());
        let saved = load(&std::fs::read(&output).expect("产物"));
        assert_eq!(media_box(&saved, 1), Rect::new(0.0, 0.0, 595.0, 842.0));
        // JSON 里 pages_spec 为空时不出现
        let json = report.to_json().encode();
        assert!(json.starts_with(r#"{"input":"#), "{json}");
        assert!(!json.contains("pages_spec"), "{json}");
        assert!(
            json.contains(r#""size_spec":"a4","width_pt":595,"height_pt":842"#),
            "{json}"
        );

        // 尺寸规格给错了
        let error =
            resize(&input_text, "a99", "", &output_text, false, "", &quiet).expect_err("未知纸型");
        assert!(error.to_string().starts_with("--size 需纸型"), "{error}");
        std::fs::remove_dir_all(dir).ok();
    }
}
