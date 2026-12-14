//! 页树的改写：提取页之后页树不再是原来的形状，拍平成一层——根的直接子节点就是留下的这些页。
//! 页面原来从中间节点继承来的属性（媒体框 / 裁剪框 / 旋转 / 资源）先落到页面自己身上，
//! 中间节点随即可被回收。

use lopdf::{Document, Object, ObjectId};

use super::accessor::{DictEntry, catalog_of, reference_of};
use super::pages::{self, PageInfo};

/// 目录的对象号
pub fn catalog_id(document: &Document) -> Result<ObjectId, String> {
    document
        .trailer
        .get(b"Root")
        .map_err(|_| "目录缺少 /Root".to_string())?
        .as_reference()
        .map_err(|_| "/Root 不是间接引用".to_string())
}

/// 目录里页树根的对象号
pub fn pages_root_id(document: &Document) -> Result<ObjectId, String> {
    catalog_of(document)
        .and_then(|catalog| catalog.entry(b"Pages"))
        .and_then(reference_of)
        .ok_or_else(|| "PDF 的目录里没有页树（缺少 /Pages）".to_string())
}

/// 把页树拍平成一层：根的子节点就是 `kept` 这些页（按给定顺序），每页的 `/Parent` 指回根。
/// `kept` 里每页带解析好的有效属性（[`pages::page_info`]）；页面字典读不出来的原样留着（调用方先校验过完整性）
pub fn flatten_page_tree(document: &mut Document, kept: &[PageInfo]) -> Result<(), String> {
    let pages_root = pages_root_id(document)?;
    for info in kept {
        let Some(mut page_dict) = document.get_dictionary(info.id).ok().cloned() else {
            continue;
        };
        // 中间节点马上就不在页树里了：从它们继承来的属性落到页面自己身上
        materialize_inherited_attributes(document, info, &mut page_dict);
        page_dict.set("Parent", Object::Reference(pages_root));
        *document
            .get_object_mut(info.id)
            .map_err(|_| format!("页面对象 {} {} 读不出来", info.id.0, info.id.1))? =
            Object::Dictionary(page_dict);
    }
    let root = document
        .get_dictionary_mut(pages_root)
        .map_err(|_| "页树根节点读不出来".to_string())?;
    root.set(
        "Kids",
        Object::Array(kept.iter().map(|info| Object::Reference(info.id)).collect()),
    );
    root.set("Count", Object::Integer(kept.len() as i64));
    Ok(())
}

/// 页面继承来的资源写在自己身上（合并时外来的页要挂到别人的页树下，不能再靠原来的祖先）
pub fn materialize_inherited_attributes(
    document: &Document,
    info: &PageInfo,
    page_dict: &mut lopdf::Dictionary,
) {
    if !page_dict.has(b"MediaBox") {
        page_dict.set("MediaBox", info.media_box.to_object());
    }
    if !page_dict.has(b"CropBox") && info.crop_box != info.media_box {
        page_dict.set("CropBox", info.crop_box.to_object());
    }
    if !page_dict.has(b"Rotate") && info.rotate != 0 {
        page_dict.set("Rotate", Object::Integer(info.rotate));
    }
    if !page_dict.has(b"Resources")
        && let Some(inherited_resources) =
            pages::inherited_attribute(document, page_dict, b"Resources")
    {
        page_dict.set("Resources", inherited_resources);
    }
}
