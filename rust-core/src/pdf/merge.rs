//! 合并：第一个文档当底，后面的文档整份并进来——页按参数序接在页树后面，资源、标注、内容流原样带过来。
//!
//! lopdf 没有合并，这里自己写：源文档的全部对象拷进目标文档（对象号重新分配、引用逐个改写），
//! 外来的页挂到目标的页树根下（继承来的属性先落到页面自己身上），再处理三类跨页的引用：
//! - 目的地：链接 / 书签 / 打开动作里的页引用随对象号改写；命名目的地并进目标的名字树，
//!   重名的改名并同步改引用它的动作
//! - 书签：每个源文档的书签包在一个以文件名命名的新书签下面，接在目标书签链的末尾
//! - 表单：字段并进目标的 AcroForm，缺省资源取并集，重名的字段改名
//!
//! 最后清掉够不着的对象（源文档的页树中间节点、目录、信息字典……）。

use std::collections::{HashMap, HashSet};

use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};

use super::accessor::{
    DictEntry, array_of, boolean_of, catalog_of, dict_of, integer_of, name_of, reference_of,
};

use crate::archive::EngineError;
use crate::contract::json::Json;

use super::dests::{self, NamedDestinations};
use super::pages;
use super::tree;
use super::{Logf, file_size, load_to_rewrite, page_infos, page_is_incomplete};

/// 改写引用时最多钻的嵌套层数（防环）
const MAX_REWRITE_DEPTH: usize = 512;
/// 字段树的最大深度（防环）
const MAX_FIELD_DEPTH: usize = 64;
/// UTF-16BE 字节序标记
const UTF16_MARKER: [u8; 2] = [0xFE, 0xFF];

/// 合并的结果（信封 data 载荷）
#[derive(Debug, Clone)]
pub struct MergeReport {
    pub output: String,
    pub inputs: Vec<String>,
    pub input_count: usize,
    pub page_count: usize,
    pub size_bytes: i64,
}

impl MergeReport {
    /// `data` 载荷
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("output", Json::str(self.output.clone())),
            (
                "inputs",
                Json::Array(self.inputs.iter().map(Json::str).collect()),
            ),
            ("input_count", Json::Int(self.input_count as i64)),
            ("page_count", Json::Int(self.page_count as i64)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 取出对象的字典改一改再写回
pub(super) fn edit_dictionary(
    document: &mut Document,
    object_id: ObjectId,
    edit: impl FnOnce(&mut Dictionary),
) -> Result<(), String> {
    let mut dictionary = document
        .get_dictionary(object_id)
        .map_err(|_| format!("对象 {} {} 不是字典", object_id.0, object_id.1))?
        .clone();
    edit(&mut dictionary);
    *document
        .get_object_mut(object_id)
        .map_err(|_| format!("对象 {} {} 读不出来", object_id.0, object_id.1))? =
        Object::Dictionary(dictionary);
    Ok(())
}

/// 文本字符串的 PDF 写法：纯 ASCII 直接写，否则 UTF-16BE 带 BOM
fn text_string(text: &str) -> Object {
    if text.is_ascii() {
        return Object::string_literal(text.as_bytes().to_vec());
    }
    let mut bytes = UTF16_MARKER.to_vec();
    bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    Object::String(bytes, StringFormat::Literal)
}

/// PDF 文本字符串读成 Rust 字符串：带 BOM 的 UTF-16BE，或字节串（先按 UTF-8，不成按 latin-1）
fn text_of(object: &Object) -> Option<String> {
    let Object::String(bytes, _) = object else {
        return None;
    };
    if bytes.starts_with(&UTF16_MARKER) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// 深拷贝进目标文档之后的对象：引用一律换成新号。超出嵌套深度的部分原样留着
fn remap_references(object: &mut Object, id_map: &HashMap<ObjectId, ObjectId>, depth: usize) {
    if depth > MAX_REWRITE_DEPTH {
        return;
    }
    match object {
        Object::Reference(object_id) => {
            if let Some(new_id) = id_map.get(object_id) {
                *object_id = *new_id;
            }
        }
        Object::Array(items) => {
            for item in items {
                remap_references(item, id_map, depth + 1);
            }
        }
        Object::Dictionary(dictionary) => {
            for (_, value) in dictionary.iter_mut() {
                remap_references(value, id_map, depth + 1);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter_mut() {
                remap_references(value, id_map, depth + 1);
            }
        }
        _ => {}
    }
}

/// 书签链的一段：顶层第一条、最后一条、全部顶层条目，以及展开时能看到的子孙条目总数
#[derive(Debug, Default)]
struct OutlineChain {
    first: Option<ObjectId>,
    last: Option<ObjectId>,
    items: Vec<ObjectId>,
    /// 这些顶层条目与它们展开的子孙加起来的条数
    open_count: i64,
}

/// 书签根下（或书签根本身指的）第一条沿 `/Next` 走到底
fn outline_chain_from(
    document: &Document,
    first: Option<ObjectId>,
) -> Result<OutlineChain, String> {
    let mut chain = OutlineChain::default();
    let mut visited = HashSet::new();
    let mut current = first;
    while let Some(item_id) = current {
        if !visited.insert(item_id) {
            break;
        }
        let item = document
            .get_dictionary(item_id)
            .map_err(|_| format!("书签 {} {} 读不出来", item_id.0, item_id.1))?;
        chain.open_count += 1 + item
            .entry(b"Count")
            .and_then(integer_of)
            .unwrap_or(0)
            .max(0);
        chain.items.push(item_id);
        chain.last = Some(item_id);
        current = item.entry(b"Next").and_then(reference_of);
    }
    chain.first = chain.items.first().copied();
    Ok(chain)
}

/// 一段书签包进一个以 `title` 命名的新书签，接在书签链的末端（`chain_last` 为空就是第一条）。
/// 返回新书签下面展开时的条数（不含它自己）
fn wrap_outlines(
    document: &mut Document,
    outlines_root: ObjectId,
    chain_last: Option<ObjectId>,
    title: &str,
    first_page: Option<ObjectId>,
    chain: OutlineChain,
) -> Result<i64, String> {
    let mut wrapper = Dictionary::new();
    wrapper.set("Title", text_string(title));
    wrapper.set("Parent", Object::Reference(outlines_root));
    if let Some(first_page) = first_page {
        wrapper.set(
            "Dest",
            Object::Array(vec![
                Object::Reference(first_page),
                Object::Name(b"Fit".to_vec()),
            ]),
        );
    }
    if let (Some(first), Some(last)) = (chain.first, chain.last) {
        wrapper.set("First", Object::Reference(first));
        wrapper.set("Last", Object::Reference(last));
        wrapper.set("Count", Object::Integer(chain.open_count));
    }
    if let Some(previous) = chain_last {
        wrapper.set("Prev", Object::Reference(previous));
    }
    let wrapper_id = document.new_object_id();
    document
        .objects
        .insert(wrapper_id, Object::Dictionary(wrapper));
    // 顶层条目改认新书签做父亲
    for item_id in &chain.items {
        edit_dictionary(document, *item_id, |item| {
            item.set("Parent", Object::Reference(wrapper_id));
        })?;
    }
    match chain_last {
        Some(previous) => {
            edit_dictionary(document, previous, |item| {
                item.set("Next", Object::Reference(wrapper_id));
            })?;
        }
        None => {
            edit_dictionary(document, outlines_root, |root| {
                root.set("First", Object::Reference(wrapper_id));
            })?;
        }
    }
    edit_dictionary(document, outlines_root, |root| {
        root.set("Last", Object::Reference(wrapper_id));
    })?;
    Ok(chain.open_count)
}

/// 合并过程中跨源文档累积的状态
struct MergeState {
    pages_root: ObjectId,
    appended_pages: Vec<ObjectId>,
    /// 目标里的命名目的地，写在 `/Dests` 字典里的那一份（原有的 + 并进来的，重名的已改名）
    legacy_names: NamedDestinations,
    /// 写在 `/Names /Dests` 名字树里的那一份（同上）
    tree_names: NamedDestinations,
    outlines_root: ObjectId,
    /// 书签链的末端
    last_outline: Option<ObjectId>,
    /// 书签根的 `/Count`：展开时能看到的条目总数
    outline_total: i64,
    /// 目标里已有的表单字段全名
    field_names: Vec<String>,
}

/// 书签根下的最后一条
fn outline_last(document: &Document, outlines_root: ObjectId) -> Option<ObjectId> {
    document
        .get_dictionary(outlines_root)
        .ok()?
        .entry(b"Last")
        .and_then(reference_of)
}

/// 目录里的书签根与它下面已有的顶层条目。没有书签根就建一个——每个文档的书签都包在一个新书签下面，根总用得上
fn existing_outline_chain(document: &mut Document) -> Result<(ObjectId, OutlineChain), String> {
    let catalog = tree::catalog_id(document)?;
    let outlines = document
        .get_dictionary(catalog)
        .map_err(|_| "目录读不出来".to_string())?
        .get(b"Outlines")
        .cloned();
    let (outlines_root, first) = match outlines {
        Ok(Object::Reference(outlines_root)) => {
            let first = document
                .get_dictionary(outlines_root)
                .ok()
                .and_then(|root| root.entry(b"First"))
                .and_then(reference_of);
            (outlines_root, first)
        }
        // 书签根直接写在目录里（不规范）：条目留着，根换成一个间接对象
        Ok(root) => {
            let first = root
                .as_dict()
                .ok()
                .and_then(|root| root.entry(b"First"))
                .and_then(reference_of);
            let outlines_root = new_outlines_root(document, catalog)?;
            (outlines_root, first)
        }
        Err(_) => {
            let outlines_root = new_outlines_root(document, catalog)?;
            (outlines_root, None)
        }
    };
    let chain = outline_chain_from(document, first)?;
    Ok((outlines_root, chain))
}

/// 建一个空的书签根挂到目录上
fn new_outlines_root(document: &mut Document, catalog: ObjectId) -> Result<ObjectId, String> {
    let mut root = Dictionary::new();
    root.set("Type", Object::Name(b"Outlines".to_vec()));
    let outlines_root = document.add_object(Object::Dictionary(root));
    edit_dictionary(document, catalog, |catalog| {
        catalog.set("Outlines", Object::Reference(outlines_root));
    })?;
    Ok(outlines_root)
}

/// 表单字典的对象号（写在目录里的那种不算——并入字段之前会先改成间接对象）
fn form_object(document: &Document) -> Option<ObjectId> {
    catalog_of(document)?
        .entry(b"AcroForm")
        .and_then(reference_of)
}

/// 表单字典（间接对象，或直接写在目录里的——多数文件如此）；没有表单就是 None
fn form_dict(document: &Document) -> Option<Dictionary> {
    let form = catalog_of(document)?.entry(b"AcroForm")?;
    dict_of(pages::resolve(document, form)?).cloned()
}

/// 表单字典的对象号：已经是间接引用的原样用，写在目录里的改成间接对象，没有表单的建一个空的
fn ensure_form_object(document: &mut Document) -> Result<ObjectId, String> {
    if let Some(form_id) = form_object(document) {
        return Ok(form_id);
    }
    let catalog = tree::catalog_id(document)?;
    let mut form = form_dict(document).unwrap_or_default();
    if !form.has(b"Fields") {
        form.set("Fields", Object::Array(Vec::new()));
    }
    let form_id = document.add_object(Object::Dictionary(form));
    edit_dictionary(document, catalog, |catalog| {
        catalog.set("AcroForm", Object::Reference(form_id));
    })?;
    Ok(form_id)
}

/// 字典里的顶层字段（不管直接写还是间接引用）
fn fields_of(document: &Document, form: &Dictionary) -> Vec<Object> {
    match form.get(b"Fields") {
        Ok(fields) => pages::resolve(document, fields)
            .and_then(array_of)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// 表单的顶层字段
fn top_level_fields(document: &Document, form_id: ObjectId) -> Vec<Object> {
    document
        .get_dictionary(form_id)
        .map(|form| fields_of(document, form))
        .unwrap_or_default()
}

/// 字段树里每个字段的全名（父名.子名）。先根后子孙，所以第一个是根自己的名字
fn collect_field_names(
    document: &Document,
    field: &Object,
    parent: &str,
    names: &mut Vec<String>,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
) {
    if depth > MAX_FIELD_DEPTH {
        return;
    }
    if let Ok(field_id) = field.as_reference()
        && !visited.insert(field_id)
    {
        return;
    }
    let Some(field_dict) = pages::resolve(document, field).and_then(dict_of) else {
        return;
    };
    let partial = field_dict.entry(b"T").and_then(text_of).unwrap_or_default();
    let full = if parent.is_empty() || partial.is_empty() {
        format!("{parent}{partial}")
    } else {
        format!("{parent}.{partial}")
    };
    if !full.is_empty() {
        names.push(full.clone());
    }
    if let Some(kids) = field_dict
        .entry(b"Kids")
        .and_then(|kids| pages::resolve(document, kids))
        .and_then(array_of)
    {
        for kid in kids {
            collect_field_names(document, kid, &full, names, depth + 1, visited);
        }
    }
}

/// 一个字段连同它树里所有字段的全名
fn names_under(document: &Document, field_id: ObjectId) -> Vec<String> {
    let mut names = Vec::new();
    collect_field_names(
        document,
        &Object::Reference(field_id),
        "",
        &mut names,
        0,
        &mut HashSet::new(),
    );
    names
}

/// 目标里已有的表单字段全名
fn form_field_names(document: &Document) -> Vec<String> {
    let mut names = Vec::new();
    let Some(form) = form_dict(document) else {
        return names;
    };
    for field in fields_of(document, &form) {
        if let Ok(field_id) = field.as_reference() {
            names.extend(names_under(document, field_id));
        }
    }
    names
}

/// 与目标里已有的字段重名时改根字段的名字（原名后加 -2、-3 ……），改完把它树里的全名记进状态
fn rename_field_if_needed(
    document: &mut Document,
    state: &mut MergeState,
    field_id: ObjectId,
    logf: Logf<'_>,
) -> Result<(), EngineError> {
    let names = names_under(document, field_id);
    if names.is_empty() {
        return Ok(());
    }
    let collides = names.iter().any(|name| state.field_names.contains(name));
    if collides {
        let root_name = document
            .get_dictionary(field_id)
            .ok()
            .and_then(|field| field.entry(b"T"))
            .and_then(text_of)
            .unwrap_or_default();
        let mut serial = 2;
        let new_name = loop {
            let candidate = format!("{root_name}-{serial}");
            let kid_prefix = format!("{candidate}.");
            let taken = state
                .field_names
                .iter()
                .any(|existing| existing == &candidate || existing.starts_with(&kid_prefix));
            if !taken {
                break candidate;
            }
            serial += 1;
        };
        edit_dictionary(document, field_id, |field| {
            field.set("T", text_string(&new_name));
        })
        .map_err(EngineError::Message)?;
        logf(format!("表单字段重名，已改名: {root_name} → {new_name}"));
        state.field_names.extend(names_under(document, field_id));
        return Ok(());
    }
    state.field_names.extend(names);
    Ok(())
}

/// 两份缺省资源取并集：同一类资源（字体、表单……）里目标没有的名字才加进来，目标里已有的优先
fn merged_default_resources(
    document: &Document,
    form_id: ObjectId,
    source: &Dictionary,
) -> Result<Dictionary, String> {
    let form = document
        .get_dictionary(form_id)
        .map_err(|_| "AcroForm 读不出来".to_string())?;
    let mut merged = form
        .entry(b"DR")
        .and_then(|resources| pages::resolve(document, resources))
        .and_then(dict_of)
        .cloned()
        .unwrap_or_default();
    for (category, source_entry) in source.iter() {
        let Some(target_dict) = merged
            .get(category)
            .ok()
            .and_then(|target_entry| pages::resolve(document, target_entry))
            .and_then(dict_of)
            .cloned()
        else {
            merged.set(category.clone(), source_entry.clone());
            continue;
        };
        // 目标里这一类资源不是字典：留着不动
        let Some(source_category) = dict_of(source_entry) else {
            continue;
        };
        let mut target_dict = target_dict;
        for (name, value) in source_category.iter() {
            if !target_dict.has(name) {
                target_dict.set(name.clone(), value.clone());
            }
        }
        merged.set(category.clone(), Object::Dictionary(target_dict));
    }
    Ok(merged)
}

/// 源文档的表单并进目标：字段接在后面（重名的改名），缺省资源取并集，
/// 目标没写缺省外观就取源的，任一方要求重画外观就保留这个要求
fn merge_form(
    destination: &mut Document,
    state: &mut MergeState,
    source: &Document,
    id_map: &HashMap<ObjectId, ObjectId>,
    logf: Logf<'_>,
) -> Result<(), EngineError> {
    let Some(source_form) = source
        .catalog()
        .ok()
        .and_then(|catalog| catalog.entry(b"AcroForm"))
        .and_then(|form| pages::resolve(source, form))
        .and_then(dict_of)
        .cloned()
    else {
        return Ok(());
    };
    let mut source_form = Object::Dictionary(source_form);
    remap_references(&mut source_form, id_map, 0);
    let Object::Dictionary(mut source_form) = source_form else {
        return Ok(());
    };
    let source_fields = match source_form.remove(b"Fields") {
        Some(fields) => fields.as_array().cloned().unwrap_or_default(),
        None => Vec::new(),
    };
    let source_resources = source_form.remove(b"DR");
    let source_default_appearance = source_form.remove(b"DA");
    let source_need_appearances = source_form
        .entry(b"NeedAppearances")
        .and_then(boolean_of)
        .unwrap_or(false);
    if source_fields.is_empty() && source_resources.is_none() {
        return Ok(());
    }
    let form_id = ensure_form_object(destination).map_err(EngineError::Message)?;
    if let Some(Object::Dictionary(source_resources)) = source_resources {
        let merged = merged_default_resources(destination, form_id, &source_resources)
            .map_err(EngineError::Message)?;
        edit_dictionary(destination, form_id, |form| {
            form.set("DR", Object::Dictionary(merged));
        })
        .map_err(EngineError::Message)?;
    }
    edit_dictionary(destination, form_id, |form| {
        if !form.has(b"DA")
            && let Some(default_appearance) = source_default_appearance
        {
            form.set("DA", default_appearance);
        }
        if source_need_appearances {
            form.set("NeedAppearances", Object::Boolean(true));
        }
    })
    .map_err(EngineError::Message)?;
    for field in &source_fields {
        if let Object::Reference(field_id) = field {
            rename_field_if_needed(destination, state, *field_id, logf)?;
        }
    }
    let existing = top_level_fields(destination, form_id);
    edit_dictionary(destination, form_id, |form| {
        let mut fields = existing;
        fields.extend(source_fields);
        form.set("Fields", Object::Array(fields));
    })
    .map_err(EngineError::Message)
}

/// 重名的命名目的地换一个没用过的键：原名后加 -2、-3 ……
fn unique_name(key: &[u8], taken: &[Vec<u8>]) -> Vec<u8> {
    let mut serial = 2;
    loop {
        let mut candidate = key.to_vec();
        candidate.extend_from_slice(format!("-{serial}").as_bytes());
        if !taken.iter().any(|used| dests::same_key(used, &candidate)) {
            return candidate;
        }
        serial += 1;
    }
}

/// 书签或动作里改名了的命名目的地跟着换名字。原地改写（不改写法），找不到的值原样留着
fn rename_name_value(value: &mut Object, renames: &[(Vec<u8>, Vec<u8>)]) {
    let new_key = match value {
        Object::Name(key) => renames
            .iter()
            .find(|(old_key, _)| old_key == key)
            .map(|(_, new_key)| Object::Name(new_key.clone())),
        Object::String(text, _) => renames
            .iter()
            .find(|(old_key, _)| old_key == text)
            .map(|(_, new_key)| Object::string_literal(new_key.clone())),
        _ => None,
    };
    if let Some(new_key) = new_key {
        *value = new_key;
    }
}

/// 书签或动作里的命名目的地换名字：`/Dest`，与 `/S /GoTo` 动作的 `/D`（跳别的文件的 `/GoToR` 不动）
fn rename_destination_names(object: &mut Object, renames: &[(Vec<u8>, Vec<u8>)], depth: usize) {
    if depth > MAX_REWRITE_DEPTH {
        return;
    }
    match object {
        Object::Dictionary(dictionary) => {
            if let Ok(dest) = dictionary.get_mut(b"Dest") {
                rename_name_value(dest, renames);
            }
            let is_local_goto = dictionary
                .entry(b"S")
                .and_then(name_of)
                .is_some_and(|action_type| action_type == b"GoTo");
            if is_local_goto && let Ok(dest) = dictionary.get_mut(b"D") {
                rename_name_value(dest, renames);
            }
            for (_, value) in dictionary.iter_mut() {
                rename_destination_names(value, renames, depth + 1);
            }
        }
        Object::Array(items) => {
            for item in items {
                rename_destination_names(item, renames, depth + 1);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter_mut() {
                rename_destination_names(value, renames, depth + 1);
            }
        }
        _ => {}
    }
}

/// 并入一个源文档
fn append_source(
    destination: &mut Document,
    state: &mut MergeState,
    source: &Document,
    title: &str,
    logf: Logf<'_>,
) -> Result<(), EngineError> {
    let source_infos = pages::page_infos(source).map_err(EngineError::Message)?;
    // 对象整份拷过来，对象号重新分配
    let mut id_map = HashMap::with_capacity(source.objects.len());
    let mut imported = Vec::with_capacity(source.objects.len());
    for (old_id, object) in &source.objects {
        let new_id = destination.new_object_id();
        destination.objects.insert(new_id, object.clone());
        id_map.insert(*old_id, new_id);
        imported.push(new_id);
    }
    if version_key(&source.version) > version_key(&destination.version) {
        destination.version = source.version.clone();
    }
    for new_id in &imported {
        if let Some(object) = destination.objects.get_mut(new_id) {
            remap_references(object, &id_map, 0);
        }
    }
    // 页面挂到目标的页树根下：从源文档的中间节点继承来的属性落到页面自己身上
    let mut first_page = None;
    for info in &source_infos {
        let Some(new_id) = id_map.get(&info.id).copied() else {
            continue;
        };
        if first_page.is_none() {
            first_page = Some(new_id);
        }
        let Some(mut page_dict) = destination.get_dictionary(new_id).ok().cloned() else {
            continue;
        };
        tree::materialize_inherited_attributes(destination, info, &mut page_dict);
        page_dict.set("Parent", Object::Reference(state.pages_root));
        *destination
            .get_object_mut(new_id)
            .map_err(|_| EngineError::Message("拷进来的页面对象读不出来".to_string()))? =
            Object::Dictionary(page_dict);
        state.appended_pages.push(new_id);
    }
    // 命名目的地：页引用随对象号改写，两种写法各留各的；与目标里已有的（两种写法都算）重名就换一个键。
    // 重名只跟「并进来之前」有的名字比：同一个源文档里字典与名字树各有一个同名目的地是常态——
    // 查的时候谁先命中各家口径不一（poppler 字典先、MuPDF 名字树先），只留一条的话总有一边解开变了页。
    // 真撞了名，两处一起改成同一个新名字，各家口径下链接都还落在原来那一页
    let mut source_legacy = dests::read_legacy_destinations(source);
    let mut source_tree = dests::read_name_tree(source);
    for (_, dest) in source_legacy.iter_mut().chain(source_tree.iter_mut()) {
        remap_references(dest, &id_map, 0);
    }
    let mut taken: Vec<Vec<u8>> = state
        .legacy_names
        .iter()
        .chain(&state.tree_names)
        .map(|(key, _)| key.clone())
        .collect();
    // 源文档自己的名字也算占着：改出来的新键不能撞上它们
    let mut source_keys: Vec<Vec<u8>> = Vec::new();
    for key in source_legacy.iter().chain(&source_tree).map(|(key, _)| key) {
        if !source_keys.iter().any(|seen| dests::same_key(seen, key)) {
            source_keys.push(key.clone());
        }
    }
    taken.extend(source_keys.iter().cloned());
    let mut renames: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for key in &source_keys {
        let exists_before = state
            .legacy_names
            .iter()
            .chain(&state.tree_names)
            .any(|(used, _)| dests::same_key(used, key));
        if exists_before {
            let new_key = unique_name(key, &taken);
            renames.push((key.clone(), new_key.clone()));
            taken.push(new_key);
        }
    }
    for (old_key, new_key) in &renames {
        for (key, _) in source_legacy.iter_mut().chain(source_tree.iter_mut()) {
            if dests::same_key(key, old_key) {
                *key = new_key.clone();
            }
        }
    }
    if !renames.is_empty() {
        for new_id in &imported {
            if let Some(object) = destination.objects.get_mut(new_id) {
                rename_destination_names(object, &renames, 0);
            }
        }
        for (old_key, new_key) in &renames {
            logf(format!(
                "命名目的地重名，已改名: {} → {}",
                String::from_utf8_lossy(old_key),
                String::from_utf8_lossy(new_key)
            ));
        }
    }
    // 书签：源文档的顶层书签包进一个以文件名命名的新书签
    let chain = source
        .catalog()
        .ok()
        .and_then(|catalog| catalog.entry(b"Outlines"))
        .and_then(reference_of)
        .and_then(|old_root| id_map.get(&old_root).copied())
        .map(|new_root| {
            let first = destination
                .get_dictionary(new_root)
                .ok()
                .and_then(|root| root.entry(b"First"))
                .and_then(reference_of);
            outline_chain_from(destination, first)
        })
        .transpose()
        .map_err(EngineError::Message)?
        .unwrap_or_default();
    let open_count = wrap_outlines(
        destination,
        state.outlines_root,
        state.last_outline,
        title,
        first_page,
        chain,
    )
    .map_err(EngineError::Message)?;
    state.last_outline = outline_last(destination, state.outlines_root);
    state.outline_total += 1 + open_count;
    state.legacy_names.extend(source_legacy);
    state.tree_names.extend(source_tree);
    merge_form(destination, state, source, &id_map, logf)
}

/// 版本号比大小：「1.10」在「1.7」之后，不能按字符串比
fn version_key(version: &str) -> (u64, u64) {
    let mut parts = version
        .split('.')
        .map(|part| part.trim().parse::<u64>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// 收尾：页树根接上新页、重数页数，书签根的 `/Count`，命名目的地写回
fn finish_merge(destination: &mut Document, state: &MergeState) -> Result<(), EngineError> {
    let root = destination
        .get_dictionary(state.pages_root)
        .map_err(|_| EngineError::Message("页树根节点读不出来".to_string()))?;
    let mut kids = match root.get(b"Kids") {
        Ok(kids) => pages::resolve(destination, kids)
            .and_then(array_of)
            .cloned()
            .ok_or_else(|| EngineError::Message("页树根节点的子页读不出来".to_string()))?,
        // 根下没有子节点：只有一个空页树的文档才这样
        Err(_)
            if pages::page_ids(destination)
                .map_err(EngineError::Message)?
                .is_empty() =>
        {
            Vec::new()
        }
        Err(_) => return Err(EngineError::Message("页树根节点的子页读不出来".to_string())),
    };
    kids.extend(
        state
            .appended_pages
            .iter()
            .map(|page_id| Object::Reference(*page_id)),
    );
    edit_dictionary(destination, state.pages_root, |root| {
        root.set("Kids", Object::Array(kids));
    })
    .map_err(EngineError::Message)?;
    let page_count = pages::page_ids(destination)
        .map_err(EngineError::Message)?
        .len();
    edit_dictionary(destination, state.pages_root, |root| {
        root.set("Count", Object::Integer(page_count as i64));
    })
    .map_err(EngineError::Message)?;
    edit_dictionary(destination, state.outlines_root, |root| {
        root.set("Count", Object::Integer(state.outline_total));
    })
    .map_err(EngineError::Message)?;
    // 两种写法各写各的；名字树原来没有、并进来的目的地要用，才建一个
    if !state.tree_names.is_empty() {
        dests::ensure_names_tree(destination).map_err(EngineError::Message)?;
    }
    dests::write_named_destinations(destination, &state.legacy_names, &state.tree_names)
        .map_err(EngineError::Message)?;
    Ok(())
}

/// 书签标题：文件名（含扩展名）
fn file_title(input: &str) -> String {
    crate::contract::gopath::base(input)
}

/// 合并多个 PDF：第一个文档当底，其余按参数序接在后面（参数序即页序）。
/// 每个源文档（含第一个）的书签包在一个以文件名命名的顶层书签下面
pub fn merge(
    inputs: &[String],
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<MergeReport, EngineError> {
    if inputs.len() < 2 {
        return Err(EngineError::Message("至少需要 2 个 PDF".to_string()));
    }
    // 全部先读完再动工：有读不进来、不完整的文档就不留半成品
    let mut documents = Vec::with_capacity(inputs.len());
    for input in inputs {
        let document = load_to_rewrite(input, password, logf)?;
        let infos = page_infos(&document)?;
        if let Some(page_idx) = infos
            .iter()
            .position(|info| page_is_incomplete(&document, info.id))
        {
            return Err(EngineError::Message(format!(
                "PDF 不完整：{input} 的第 {} 页的内容读不出来（文件可能被截断）",
                page_idx + 1
            )));
        }
        documents.push(document);
    }
    let mut destination = documents.remove(0);
    let mut state =
        init_state(&mut destination, &file_title(&inputs[0])).map_err(EngineError::Message)?;
    for (source, input) in documents.iter().zip(inputs.iter().skip(1)) {
        append_source(
            &mut destination,
            &mut state,
            source,
            &file_title(input),
            logf,
        )?;
    }
    finish_merge(&mut destination, &state)?;
    let page_count = pages::page_ids(&destination)
        .map_err(EngineError::Message)?
        .len();
    destination.prune_objects();
    super::write::save_document(&mut destination, output)?;
    Ok(MergeReport {
        output: output.to_string(),
        inputs: inputs.to_vec(),
        input_count: inputs.len(),
        page_count,
        size_bytes: file_size(output),
    })
}

/// 第一个文档当底：页树根、书签（自己的书签同样包一层）、已有的命名目的地与字段名
fn init_state(document: &mut Document, first_title: &str) -> Result<MergeState, String> {
    let pages_root = tree::pages_root_id(document)?;
    let first_page = pages::page_ids(document)?.first().copied();
    let legacy_names = dests::read_legacy_destinations(document);
    let tree_names = dests::read_name_tree(document);
    let (outlines_root, chain) = existing_outline_chain(document)?;
    let open_count = wrap_outlines(
        document,
        outlines_root,
        None,
        first_title,
        first_page,
        chain,
    )?;
    Ok(MergeState {
        pages_root,
        appended_pages: Vec::new(),
        legacy_names,
        tree_names,
        outlines_root,
        last_outline: outline_last(document, outlines_root),
        outline_total: 1 + open_count,
        field_names: form_field_names(document),
    })
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{load, scratch_dir, serialize, temp_path, write_fixture};
    use super::*;

    /// 两页的文档。第 1 页三条注释：指向第 2 页的链接（显式目的地）、命名目的地链接（next）、表单文本框 name；
    /// 书签 chapter 指向第 2 页；命名目的地写在目录的 /Dests 字典里。
    /// 两份文档用同一套对象号——并进来之后必须重新分配，不能撞
    fn two_page_doc(field_name: &str, chapter_title: &str) -> Vec<u8> {
        let bodies: Vec<String> = (1..=26)
            .map(|object_number| {
                match object_number {
                    1 => "<< /Type /Catalog /Pages 2 0 R /Dests 20 0 R /Outlines 21 0 R /AcroForm << /Fields [24 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 25 0 R >> >> >> >>".to_string(),
                    2 => "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
                    3 => "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> /Contents 4 0 R /Annots [10 0 R 11 0 R 24 0 R] >>".to_string(),
                    4 => stream("BT /F1 12 Tf 10 10 Td (hello) Tj ET"),
                    5 => "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 26 0 R >> >> /Contents 6 0 R >>".to_string(),
                    6 => stream("BT /F1 12 Tf 10 10 Td (world) Tj ET"),
                    10 => "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /A << /S /GoTo /D [5 0 R /XYZ null null null] >> >>".to_string(),
                    11 => "<< /Type /Annot /Subtype /Link /Rect [0 20 10 30] /Dest (next) >>".to_string(),
                    20 => "<< /next [5 0 R /Fit] >>".to_string(),
                    21 => "<< /Type /Outlines /First 22 0 R /Last 22 0 R /Count 1 >>".to_string(),
                    22 => format!("<< /Title ({chapter_title}) /Parent 21 0 R /Dest [5 0 R /Fit] >>"),
                    24 => format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T ({field_name}) /Rect [0 100 50 110] /P 3 0 R >>"),
                    25 | 26 => "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
                    _ => "<< >>".to_string(),
                }
            })
            .collect();
        serialize(&bodies)
    }

    /// 不带压缩的内容流
    fn stream(text: &str) -> String {
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len())
    }

    /// 两页的朴素文档：没有书签、命名目的地、表单
    fn plain_doc() -> Vec<u8> {
        serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
        ])
    }

    /// 第 2 页的内容流指向一个不是数据流的对象：文件不完整
    fn broken_doc() -> Vec<u8> {
        serialize(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R >>",
            "<< >>",
        ])
    }

    fn annotation_ids(document: &Document, page_id: ObjectId) -> Vec<ObjectId> {
        dests::page_annotations(document, page_id)
            .expect("注释数组")
            .1
            .iter()
            .filter_map(reference_of)
            .collect()
    }

    fn link_target(
        document: &Document,
        annotation_id: ObjectId,
        names: &NamedDestinations,
    ) -> Option<ObjectId> {
        let annotation = document.get_dictionary(annotation_id).expect("注释");
        dests::annotation_destination(document, annotation)
            .and_then(|dest| dests::destination_page(document, dest, names))
    }

    /// 书签条目的某个字段指向的对象号
    fn pointed_to(document: &Document, item_id: ObjectId, key: &[u8]) -> Option<ObjectId> {
        document
            .get_dictionary(item_id)
            .ok()?
            .entry(key)
            .and_then(reference_of)
    }

    fn keys_of(names: &NamedDestinations) -> Vec<Vec<u8>> {
        names.iter().map(|(key, _)| key.clone()).collect()
    }

    fn title_of(document: &Document, item_id: ObjectId) -> Option<String> {
        document
            .get_dictionary(item_id)
            .ok()?
            .entry(b"Title")
            .and_then(text_of)
    }

    fn dest_page(document: &Document, item_id: ObjectId) -> Option<ObjectId> {
        let item = document.get_dictionary(item_id).ok()?;
        dests::destination_page(document, item.entry(b"Dest")?, &[])
    }

    fn integer_entry(document: &Document, dict_id: ObjectId, key: &[u8]) -> Option<i64> {
        document
            .get_dictionary(dict_id)
            .ok()?
            .get(key)
            .ok()?
            .as_i64()
            .ok()
    }

    fn merge_pair(
        dir: &std::path::Path,
        logs: &std::cell::RefCell<Vec<String>>,
    ) -> (MergeReport, String) {
        let first = write_fixture(dir, "a.pdf", &two_page_doc("name", "chapter"));
        let second = write_fixture(dir, "b.pdf", &two_page_doc("name", "chapter"));
        let output = temp_path(dir, "merged.pdf");
        let report = merge(
            &[first.clone(), second.clone()],
            &output,
            "",
            &|message: String| logs.borrow_mut().push(message),
        )
        .expect("合并");
        assert_eq!(report.inputs, vec![first, second]);
        assert_eq!(report.input_count, 2);
        assert_eq!(
            report.size_bytes,
            std::fs::metadata(&output).expect("产物").len() as i64
        );
        (report, output)
    }

    /// 两页的文档，同一个名字 next 在 /Dests 字典与名字树里各有一条：字典里的指向第 2 页，名字树里的指向第 1 页；
    /// 第 1 页上有一条链接写的是名字 next
    fn both_forms_doc(tree_key: &str) -> Vec<u8> {
        let mut bodies: Vec<String> = (1..=27).map(|_| "<< >>".to_string()).collect();
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R /Dests 20 0 R /Names << /Dests 27 0 R >> >>"
            .to_string();
        bodies[1] = "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string();
        bodies[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> /Annots [11 0 R] >>".to_string();
        bodies[4] =
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> >>".to_string();
        bodies[10] =
            "<< /Type /Annot /Subtype /Link /Rect [0 20 10 30] /Dest (next) >>".to_string();
        bodies[19] = "<< /next [5 0 R /Fit] >>".to_string();
        bodies[26] = format!("<< /Names [({tree_key}) [3 0 R /Fit]] >>");
        serialize(&bodies)
    }

    /// 同一个源文档里，目录的 /Dests 字典与名字树各有一个同名的目的地：并进来之后不算重名，
    /// 两处原样各留各的——查的时候谁先命中各家口径不一（poppler 字典先、MuPDF 名字树先），
    /// 只留一条的话总有一边的链接换了页。真撞了名，两处一起改成同一个新名字
    #[test]
    fn same_name_in_both_forms_of_one_source_is_not_a_collision() {
        let dir = scratch_dir("merge-names");
        let both_forms = write_fixture(&dir, "both.pdf", &both_forms_doc("next"));
        let quiet = std::cell::RefCell::new(Vec::new());
        let logf = |message: String| quiet.borrow_mut().push(message);

        // 目标里没有命名目的地：两处都并进来，各在各的容器里（/Dests 字典是新建的）
        let plain = write_fixture(&dir, "plain.pdf", &plain_doc());
        let output = temp_path(&dir, "after-plain.pdf");
        merge(&[plain, both_forms.clone()], &output, "", &logf).expect("合并");
        assert!(
            quiet
                .borrow()
                .iter()
                .all(|line| !line.contains("命名目的地重名")),
            "{:?}",
            quiet.borrow()
        );
        let document = load(&std::fs::read(&output).expect("产物"));
        let pages = pages::page_infos(&document).expect("页");
        assert_eq!(
            keys_of(&dests::read_legacy_destinations(&document)),
            [b"next".to_vec()]
        );
        assert_eq!(
            keys_of(&dests::read_name_tree(&document)),
            [b"next".to_vec()]
        );
        let link = annotation_ids(&document, pages[2].id)[0];
        assert_eq!(
            link_target(&document, link, &dests::read_named_destinations(&document)),
            Some(pages[3].id)
        );

        // 目标里已经有 next：源文档的两处一起改名，链接跟着改；各处的目标页都没变
        let first = write_fixture(&dir, "a.pdf", &two_page_doc("name", "chapter"));
        let output = temp_path(&dir, "after-named.pdf");
        merge(&[first, both_forms], &output, "", &logf).expect("合并");
        assert!(
            quiet
                .borrow()
                .iter()
                .any(|line| line == "命名目的地重名，已改名: next → next-2"),
            "{:?}",
            quiet.borrow()
        );
        let document = load(&std::fs::read(&output).expect("产物"));
        let pages = pages::page_infos(&document).expect("页");
        assert_eq!(
            keys_of(&dests::read_legacy_destinations(&document)),
            [b"next".to_vec(), b"next-2".to_vec()]
        );
        assert_eq!(
            keys_of(&dests::read_name_tree(&document)),
            [b"next-2".to_vec()]
        );
        let link = annotation_ids(&document, pages[2].id)[0];
        assert_eq!(
            link_target(&document, link, &dests::read_named_destinations(&document)),
            Some(pages[3].id)
        );
        assert_eq!(
            link_target(&document, link, &dests::read_name_tree(&document)),
            Some(pages[2].id)
        );
        std::fs::remove_dir_all(dir).ok();
    }

    /// 改出来的新键不能撞上同一个源文档里别的名字：目标有 next，源文档字典里是 next、名字树里是 next-2
    #[test]
    fn a_renamed_key_avoids_the_other_names_of_the_same_source() {
        let dir = scratch_dir("merge-unique");
        let first = write_fixture(&dir, "a.pdf", &two_page_doc("name", "chapter"));
        let second = write_fixture(&dir, "b.pdf", &both_forms_doc("next-2"));
        let output = temp_path(&dir, "merged.pdf");
        let quiet = std::cell::RefCell::new(Vec::new());
        let logf = |message: String| quiet.borrow_mut().push(message);
        merge(&[first, second], &output, "", &logf).expect("合并");
        assert!(
            quiet
                .borrow()
                .iter()
                .any(|line| line == "命名目的地重名，已改名: next → next-3"),
            "{:?}",
            quiet.borrow()
        );
        let document = load(&std::fs::read(&output).expect("产物"));
        assert_eq!(
            keys_of(&dests::read_legacy_destinations(&document)),
            [b"next".to_vec(), b"next-3".to_vec()]
        );
        assert_eq!(
            keys_of(&dests::read_name_tree(&document)),
            [b"next-2".to_vec()]
        );
        let pages = pages::page_infos(&document).expect("页");
        let link = annotation_ids(&document, pages[2].id)[0];
        assert_eq!(
            link_target(&document, link, &dests::read_legacy_destinations(&document)),
            Some(pages[3].id)
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn merge_appends_pages_and_keeps_every_link_working() {
        let dir = scratch_dir("merge");
        let logs = std::cell::RefCell::new(Vec::new());
        let (report, output) = merge_pair(&dir, &logs);
        assert_eq!(report.page_count, 4);
        assert_eq!(
            report.to_json().encode(),
            format!(
                r#"{{"output":{},"inputs":[{},{}],"input_count":2,"page_count":4,"size_bytes":{}}}"#,
                Json::str(output.clone()).encode(),
                Json::str(dir.join("a.pdf").to_string_lossy().into_owned()).encode(),
                Json::str(dir.join("b.pdf").to_string_lossy().into_owned()).encode(),
                report.size_bytes
            )
        );

        let document = load(&std::fs::read(&output).expect("读回"));
        let pages = pages::page_infos(&document).expect("页");
        assert_eq!(pages.len(), 4);
        // 页序 = 参数序
        for (page_idx, expected) in ["hello", "world", "hello", "world"].iter().enumerate() {
            let content = document.get_page_content(pages[page_idx].id);
            assert!(String::from_utf8_lossy(&content).contains(expected));
        }

        // a 的第 1 页：显式链接与命名链接都还指向 a 的第 2 页
        let names = dests::read_named_destinations(&document);
        let first_page_annots = annotation_ids(&document, pages[0].id);
        assert_eq!(first_page_annots.len(), 3);
        assert_eq!(
            link_target(&document, first_page_annots[0], &names),
            Some(pages[1].id)
        );
        assert_eq!(
            link_target(&document, first_page_annots[1], &names),
            Some(pages[1].id)
        );
        // b 的第 1 页：命名链接改了名，指向 b 的第 2 页
        let third_page_annots = annotation_ids(&document, pages[2].id);
        assert_eq!(
            link_target(&document, third_page_annots[0], &names),
            Some(pages[3].id)
        );
        assert_eq!(
            link_target(&document, third_page_annots[1], &names),
            Some(pages[3].id)
        );
        // a 的 next 原样留在 /Dests 字典里；b 的 next 改名后还是写在字典里——两份都不用名字树，就不建
        let catalog = catalog_of(&document).expect("目录");
        assert!(catalog.has(b"Dests"));
        assert!(!catalog.has(b"Names"));
        assert_eq!(
            keys_of(&dests::read_legacy_destinations(&document)),
            vec![b"next".to_vec(), b"next-2".to_vec()]
        );
        assert_eq!(
            keys_of(&dests::read_name_tree(&document)),
            Vec::<Vec<u8>>::new()
        );
        let logs = logs.into_inner();
        assert!(
            logs.contains(&"命名目的地重名，已改名: next → next-2".to_string()),
            "{logs:?}"
        );
        assert!(
            logs.contains(&"表单字段重名，已改名: name → name-2".to_string()),
            "{logs:?}"
        );

        // 书签：两个以文件名命名的顶层书签串成链，各自包着原文档的书签
        let catalog_id = tree::catalog_id(&document).expect("目录");
        let outlines_root = pointed_to(&document, catalog_id, b"Outlines").expect("书签根");
        let wrapper_a = pointed_to(&document, outlines_root, b"First").expect("第一条书签");
        let wrapper_b = pointed_to(&document, outlines_root, b"Last").expect("最后一条书签");
        assert_ne!(wrapper_a, wrapper_b);
        assert_eq!(pointed_to(&document, wrapper_a, b"Next"), Some(wrapper_b));
        assert_eq!(pointed_to(&document, wrapper_b, b"Prev"), Some(wrapper_a));
        assert_eq!(title_of(&document, wrapper_a).as_deref(), Some("a.pdf"));
        assert_eq!(title_of(&document, wrapper_b).as_deref(), Some("b.pdf"));
        assert_eq!(integer_entry(&document, outlines_root, b"Count"), Some(4));
        // 包装书签跳到自己文档的第一页
        assert_eq!(dest_page(&document, wrapper_a), Some(pages[0].id));
        assert_eq!(dest_page(&document, wrapper_b), Some(pages[2].id));
        // 原文档的书签挂在各自的包装下面，目标页跟着对象号走了
        for (wrapper, target) in [(wrapper_a, pages[1].id), (wrapper_b, pages[3].id)] {
            let chapter = pointed_to(&document, wrapper, b"First").expect("子书签");
            assert_eq!(pointed_to(&document, chapter, b"Parent"), Some(wrapper));
            assert_eq!(title_of(&document, chapter).as_deref(), Some("chapter"));
            assert_eq!(dest_page(&document, chapter), Some(target));
        }

        // 表单：字段接在后面，重名的改了名；缺省资源取并集
        let form_id = form_object(&document).expect("表单是间接对象");
        let field_ids: Vec<ObjectId> = top_level_fields(&document, form_id)
            .iter()
            .filter_map(reference_of)
            .collect();
        assert_eq!(field_ids.len(), 2);
        assert_eq!(names_under(&document, field_ids[0]), vec!["name"]);
        assert_eq!(names_under(&document, field_ids[1]), vec!["name-2"]);
        let base_font = document
            .get_dictionary(form_id)
            .ok()
            .and_then(|form| form.entry(b"DR"))
            .and_then(|resources| pages::resolve(&document, resources))
            .and_then(dict_of)
            .and_then(|resources| resources.entry(b"Font"))
            .and_then(|fonts| pages::resolve(&document, fonts))
            .and_then(dict_of)
            .and_then(|fonts| fonts.entry(b"Helv"))
            .and_then(|font| pages::resolve(&document, font))
            .and_then(dict_of)
            .and_then(|font| font.entry(b"BaseFont"))
            .and_then(name_of)
            .map(|name| name.to_vec());
        assert_eq!(base_font, Some(b"Helvetica".to_vec()));
    }

    #[test]
    fn merge_wraps_documents_without_outlines_or_forms() {
        let dir = scratch_dir("merge-plain");
        let first = write_fixture(&dir, "one.pdf", &plain_doc());
        let second = write_fixture(&dir, "two.pdf", &plain_doc());
        let output = temp_path(&dir, "merged.pdf");
        let report = merge(&[first, second], &output, "", &|_: String| {}).expect("合并");
        assert_eq!(report.page_count, 4);

        let document = load(&std::fs::read(&output).expect("读回"));
        let catalog = document.catalog().expect("目录");
        // 只多出两个以文件名命名的顶层书签；不凭空添表单和名字树
        assert!(!catalog.has(b"AcroForm"));
        assert!(!catalog.has(b"Names"));
        assert!(!catalog.has(b"Dests"));
        let outlines_root = pointed_to(
            &document,
            tree::catalog_id(&document).expect("目录"),
            b"Outlines",
        )
        .expect("书签根");
        let first_wrapper = pointed_to(&document, outlines_root, b"First").expect("第一条书签");
        let last_wrapper = pointed_to(&document, outlines_root, b"Last").expect("最后一条书签");
        assert_eq!(
            title_of(&document, first_wrapper).as_deref(),
            Some("one.pdf")
        );
        assert_eq!(
            title_of(&document, last_wrapper).as_deref(),
            Some("two.pdf")
        );
        // 没有子条目的包装书签不带 First / Count
        assert!(
            !document
                .get_dictionary(first_wrapper)
                .expect("书签")
                .has(b"First")
        );
        assert_eq!(integer_entry(&document, outlines_root, b"Count"), Some(2));
        // 页树根的 Count 是实际的页数
        let pages_root = tree::pages_root_id(&document).expect("页树");
        assert_eq!(integer_entry(&document, pages_root, b"Count"), Some(4));
    }

    #[test]
    fn merge_needs_two_pdfs() {
        let error = merge(&["a.pdf".to_string()], "out.pdf", "", &|_: String| {})
            .expect_err("一个输入不够");
        assert!(
            matches!(error, EngineError::Message(ref message) if message == "至少需要 2 个 PDF"),
            "{error:?}"
        );
    }

    #[test]
    fn an_incomplete_source_stops_the_merge() {
        let dir = scratch_dir("merge-truncated");
        let first = write_fixture(&dir, "one.pdf", &plain_doc());
        let second = write_fixture(&dir, "two.pdf", &broken_doc());
        let output = temp_path(&dir, "merged.pdf");
        let error =
            merge(&[first, second.clone()], &output, "", &|_: String| {}).expect_err("应当报错");
        let EngineError::Message(message) = error else {
            panic!("应当是文案错误: {error:?}");
        };
        assert_eq!(
            message,
            format!("PDF 不完整：{second} 的第 2 页的内容读不出来（文件可能被截断）")
        );
        assert!(!std::path::Path::new(&output).exists());
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(version_key("1.10") > version_key("1.7"));
        assert!(version_key("2.0") > version_key("1.10"));
        assert_eq!(version_key("1.7"), version_key("1.7"));
    }
}
