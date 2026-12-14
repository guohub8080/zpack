//! 目的地（destination）：链接与书签「跳到哪一页」。显式写法是 `[页对象引用 /XYZ 左 上 缩放]`，
//! 也可以只写一个名字，到目录的命名目的地里去查（PDF 1.1 的 `/Dests` 字典，或 `/Names /Dests` 名字树）。
//!
//! 提取页之后这些引用会悬空：被摘掉的页、被摘掉的书签。这里负责收尾——命名目的地只留落在保留页上的，
//! 目的地解析不到保留页的链接注释从页面上摘掉，表单字段只留小部件还在页面上的。
//! 不管的话，产物里会留下指向空处的链接（pdfcpu 的提取就是这么留的：`/D [ null /XYZ … ]`，点了没反应）。
//!
//! 合并文档时的目的地改写在 `merge.rs` 里，用的是同一套读法。

use std::collections::HashSet;

use lopdf::{Dictionary, Document, Object, ObjectId};

use super::accessor::{
    DictEntry, array_of, catalog_of, dict_of, integer_of, name_of, reference_of,
};

use super::{pages, tree};

/// 名字树的最大深度（防环）
const MAX_NAME_TREE_DEPTH: usize = 256;
/// 字段树的最大深度（防环）
const MAX_FIELD_DEPTH: usize = 64;

/// 命名目的地：键（名称的字节，或字符串的原始字节）与目的地对象，按文件里的顺序
pub type NamedDestinations = Vec<(Vec<u8>, Object)>;

/// 读出文档全部命名目的地（两种写法都认：先字典后名字树）。一个名字两处都有的话，查的时候先命中先算
pub fn read_named_destinations(document: &Document) -> NamedDestinations {
    let mut entries = read_legacy_destinations(document);
    entries.extend(read_name_tree(document));
    entries
}

/// 目录 `/Dests` 字典里的命名目的地（PDF 1.1 的写法）
pub fn read_legacy_destinations(document: &Document) -> NamedDestinations {
    let mut entries = NamedDestinations::new();
    if let Some(dests_dict) = catalog_of(document)
        .and_then(|catalog| catalog.entry(b"Dests"))
        .and_then(|dests| pages::resolve(document, dests))
        .and_then(dict_of)
    {
        for (key, dest) in dests_dict.iter() {
            entries.push((key.clone(), dest.clone()));
        }
    }
    entries
}

/// `/Names /Dests` 名字树里的命名目的地（PDF 1.2 起）
pub fn read_name_tree(document: &Document) -> NamedDestinations {
    let mut entries = NamedDestinations::new();
    if let Some(tree_root) = dests_tree_root(document) {
        collect_name_tree(document, tree_root, 0, &mut HashSet::new(), &mut entries);
    }
    entries
}

/// `/Names /Dests` 名字树根节点的对象号（根得是间接对象，子节点才引用得到它）
fn dests_tree_root(document: &Document) -> Option<ObjectId> {
    catalog_of(document)?
        .entry(b"Names")
        .and_then(|names| pages::resolve(document, names))
        .and_then(dict_of)
        .and_then(|names| names.entry(b"Dests"))
        .and_then(reference_of)
}

fn collect_name_tree(
    document: &Document,
    node_id: ObjectId,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
    entries: &mut NamedDestinations,
) {
    if depth > MAX_NAME_TREE_DEPTH || !visited.insert(node_id) {
        return;
    }
    let Ok(node) = document.get_dictionary(node_id) else {
        return;
    };
    // 叶子节点带 /Names：键与值交替的一个数组
    if let Some(names) = node
        .entry(b"Names")
        .and_then(|names| pages::resolve(document, names))
        .and_then(array_of)
    {
        for pair in names.chunks(2) {
            if let [key, dest] = pair
                && let Some(key_bytes) = key_bytes(key)
            {
                entries.push((key_bytes, dest.clone()));
            }
        }
    }
    let Some(kids) = node
        .entry(b"Kids")
        .and_then(|kids| pages::resolve(document, kids))
        .and_then(array_of)
    else {
        return;
    };
    for kid in kids {
        if let Ok(kid_id) = kid.as_reference() {
            collect_name_tree(document, kid_id, depth + 1, visited, entries);
        }
    }
}

/// 目的地的键：PDF 名称的字节，或字符串的原始字节
fn key_bytes(object: &Object) -> Option<Vec<u8>> {
    match object {
        Object::Name(name) => Some(name.clone()),
        Object::String(text, _) => Some(text.clone()),
        _ => None,
    }
}

/// 一个键的几种文本写法：带 BOM 的 UTF-16BE 解出来；其余字节串先按 UTF-8 解，
/// 再留一份按 latin-1 逐字节转的（名称是 UTF-8，不带 BOM 的字符串多是 PDFDocEncoding——与 latin-1 的差异在控制字符区）
fn key_texts(bytes: &[u8]) -> Vec<String> {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return vec![String::from_utf16_lossy(&units)];
    }
    let mut texts = Vec::new();
    if let Ok(text) = std::str::from_utf8(bytes) {
        texts.push(text.to_string());
    }
    texts.push(bytes.iter().map(|&byte| byte as char).collect());
    texts
}

/// 两个键是不是同一个名字：字节完全相同，或文本写法相同（名称与字符串写法不同的同一个名字也算）
pub fn same_key(left: &[u8], right: &[u8]) -> bool {
    left == right
        || key_texts(left)
            .iter()
            .any(|text| key_texts(right).contains(text))
}

/// 按键查命名目的地：先比字节，再按文本写法比
pub fn lookup_name<'a>(names: &'a [(Vec<u8>, Object)], key: &[u8]) -> Option<&'a Object> {
    if let Some((_, dest)) = names.iter().find(|(candidate, _)| candidate == key) {
        return Some(dest);
    }
    names
        .iter()
        .find(|(candidate, _)| same_key(candidate, key))
        .map(|(_, dest)| dest)
}

/// 目的地最终落在哪一页的对象号上。显式写法直接取第一项；命名的到表里查。
/// 解析不出来（页引用悬空、名字没登记）就是 None
pub fn destination_page(
    document: &Document,
    dest: &Object,
    names: &[(Vec<u8>, Object)],
) -> Option<ObjectId> {
    match dest {
        Object::Array(items) => items.first().and_then(reference_of),
        Object::Name(name) | Object::String(name, _) => {
            lookup_name(names, name).and_then(|found| destination_page(document, found, &[]))
        }
        Object::Reference(_) => pages::resolve(document, dest)
            .and_then(|resolved| destination_page(document, resolved, names)),
        _ => None,
    }
}

/// 链接注释指向哪里：`/A` 里 `/S /GoTo` 的 `/D`，或老写法的 `/Dest`。
/// 不是跳到本文档某页的注释（网址、跳别的文件、高亮、表单小部件……）返回 None——这些注释不用动
pub fn annotation_destination<'a>(
    document: &'a Document,
    annotation: &'a Dictionary,
) -> Option<&'a Object> {
    if let Ok(action) = annotation.get(b"A") {
        let action = pages::resolve(document, action)?;
        let action_dict = dict_of(action)?;
        let is_local_goto = action_dict
            .entry(b"S")
            .and_then(name_of)
            .is_some_and(|action_type| action_type == b"GoTo");
        return if is_local_goto {
            action_dict.entry(b"D")
        } else {
            None
        };
    }
    annotation.entry(b"Dest")
}

/// 这条链接的目的地还在不在保留页上；不是本地链接的注释恒为 true
fn link_stays(
    document: &Document,
    annotation: &Object,
    kept_names: &NamedDestinations,
    kept_pages: &HashSet<ObjectId>,
) -> bool {
    let Some(annotation_dict) = pages::resolve(document, annotation).and_then(dict_of) else {
        return true;
    };
    match annotation_destination(document, annotation_dict) {
        Some(dest) => destination_page(document, dest, kept_names)
            .is_some_and(|page_id| kept_pages.contains(&page_id)),
        None => true,
    }
}

/// 页面上的注释数组：间接引用的数组返回它的对象号与内容，直接写的返回 None 与内容
pub(super) fn page_annotations(
    document: &Document,
    page_id: ObjectId,
) -> Option<(Option<ObjectId>, Vec<Object>)> {
    let page_dict = document.get_dictionary(page_id).ok()?;
    match page_dict.entry(b"Annots")? {
        Object::Reference(array_id) => Some((
            Some(*array_id),
            document
                .get_object(*array_id)
                .ok()
                .and_then(array_of)?
                .clone(),
        )),
        Object::Array(items) => Some((None, items.clone())),
        _ => None,
    }
}

/// 页面注释数组的落点：改间接引用的数组本体，或改页面字典里的直接数组
pub(super) fn set_page_annotations(
    document: &mut Document,
    page_id: ObjectId,
    array_id: Option<ObjectId>,
    items: Vec<Object>,
) -> Result<(), String> {
    match array_id {
        Some(array_id) => {
            *document
                .get_object_mut(array_id)
                .map_err(|_| format!("注释数组 {} {} 读不出来", array_id.0, array_id.1))? =
                Object::Array(items);
        }
        None => {
            document
                .get_dictionary_mut(page_id)
                .map_err(|_| "页面字典读不出来".to_string())?
                .set("Annots", Object::Array(items));
        }
    }
    Ok(())
}

/// 提取页之后的收尾（`kept_pages` 按页序）：
/// 摘掉目的地已不在保留页上的链接注释，命名目的地只留落在保留页上的；
/// 书签只留目标页还在的条目（目标页没了的条目摘掉，它的子条目提上来），打开动作落在被摘掉的页上才去掉；
/// 页标签、逻辑文章、结构树去掉；表单字段只留小部件还在页面上的。返回摘掉的链接数
pub fn prune_after_extract(
    document: &mut Document,
    kept_pages: &[ObjectId],
) -> Result<usize, String> {
    let kept_set: HashSet<ObjectId> = kept_pages.iter().copied().collect();
    // 书签与打开动作按「原来指向哪一页」定去留：拿摘之前的全量名字表解析。
    // 拿摘之后的查，名字刚被摘掉的条目会被当成本来就没有目的地而留下
    let all_names = read_named_destinations(document);
    // 两种写法各自过滤、各自写回：不往对方的入口里添
    let kept_legacy = live_entries(document, read_legacy_destinations(document), &kept_set);
    let kept_tree = live_entries(document, read_name_tree(document), &kept_set);
    let mut kept_names = kept_legacy.clone();
    kept_tree
        .iter()
        .for_each(|entry| kept_names.push(entry.clone()));
    let mut removed_links = 0;
    for &page_id in kept_pages {
        let Some((array_id, annotations)) = page_annotations(document, page_id) else {
            continue;
        };
        let total = annotations.len();
        let kept: Vec<Object> = annotations
            .into_iter()
            .filter(|annotation| link_stays(document, annotation, &kept_names, &kept_set))
            .collect();
        removed_links += total - kept.len();
        if kept.len() != total {
            set_page_annotations(document, page_id, array_id, kept)?;
        }
    }
    write_named_destinations(document, &kept_legacy, &kept_tree)?;
    prune_catalog(document, kept_pages, &all_names, &kept_set)?;
    Ok(removed_links)
}

/// 只留目标页还在保留页上的命名目的地
fn live_entries(
    document: &Document,
    entries: NamedDestinations,
    kept_set: &HashSet<ObjectId>,
) -> NamedDestinations {
    entries
        .into_iter()
        .filter(|(_, dest)| {
            destination_page(document, dest, &[]).is_some_and(|page_id| kept_set.contains(&page_id))
        })
        .collect()
}

/// 命名目的地写回去，两种写法各写各的（[`read_legacy_destinations`] 与 [`read_name_tree`] 读出来的那两份）：
/// 字典还是字典，名字树按键升序重新搭（[`build_name_tree`]）。一份不剩的时候把这个入口整个摘掉；
/// 原来没有的入口，只有并进来的目的地确实用这种写法时才新建
pub fn write_named_destinations(
    document: &mut Document,
    legacy_entries: &[(Vec<u8>, Object)],
    tree_entries: &[(Vec<u8>, Object)],
) -> Result<(), String> {
    let catalog_id = tree::catalog_id(document)?;
    let dests_object_id = document
        .get_dictionary(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?
        .entry(b"Dests")
        .and_then(reference_of);
    let has_direct_dests = dests_object_id.is_none()
        && document
            .get_dictionary(catalog_id)
            .map_err(|_| "目录读不出来".to_string())?
            .has(b"Dests");
    match dests_object_id {
        Some(dests_id) => {
            if legacy_entries.is_empty() {
                // 字典空了：从目录里摘掉引用，字典对象本身没人引用了，一并回收
                document
                    .get_dictionary_mut(catalog_id)
                    .map_err(|_| "目录读不出来".to_string())?
                    .remove(b"Dests");
            } else {
                *document
                    .get_object_mut(dests_id)
                    .map_err(|_| "命名目的地字典读不出来".to_string())? =
                    Object::Dictionary(destinations_dict(legacy_entries));
            }
        }
        // 直接写在目录里的 /Dests
        None if has_direct_dests => {
            let catalog = document
                .get_dictionary_mut(catalog_id)
                .map_err(|_| "目录读不出来".to_string())?;
            if legacy_entries.is_empty() {
                catalog.remove(b"Dests");
            } else {
                catalog.set(
                    "Dests",
                    Object::Dictionary(destinations_dict(legacy_entries)),
                );
            }
        }
        // 原来没有 /Dests：并进来的源文档用的是这种写法才需要新建（提取页只会减、不会多）
        None if !legacy_entries.is_empty() => {
            let dests_id =
                document.add_object(Object::Dictionary(destinations_dict(legacy_entries)));
            document
                .get_dictionary_mut(catalog_id)
                .map_err(|_| "目录读不出来".to_string())?
                .set("Dests", Object::Reference(dests_id));
        }
        None => {}
    }
    if let Some(tree_root_id) = dests_tree_root(document) {
        if tree_entries.is_empty() {
            // 名字树的一个入口空了：从 /Names 里摘掉；/Names 里别的东西也没了就连它一起摘
            remove_names_entry(document, catalog_id, b"Dests")?;
        } else {
            // 重新搭一棵（旧树的节点没人引用了，一并回收）
            let root = build_name_tree(document, tree_entries);
            *document
                .get_object_mut(tree_root_id)
                .map_err(|_| "命名目的地名字树读不出来".to_string())? = Object::Dictionary(root);
        }
    }
    Ok(())
}

/// 一片名字树叶子最多装几个键；再多就分成几片叶子、根节点只带 /Kids
/// （规范没有规定数字，只要求各片按键升序、`/Limits` 是这一片的最小键与最大键）
const NAME_TREE_LEAF_LIMIT: usize = 64;

/// 按键升序搭名字树的根节点，叶子多的时候叶子对象是新分配的。
/// 键是字节串（规范 7.9.6：名字树的键是 string，不是 name），按字节升序；
/// 重名的键只留排在前面的那一个（读的时候命中的就是它）
fn build_name_tree(document: &mut Document, entries: &[(Vec<u8>, Object)]) -> Dictionary {
    let mut sorted: Vec<&(Vec<u8>, Object)> = entries.iter().collect();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    sorted.dedup_by(|kept, duplicate| kept.0 == duplicate.0);
    if sorted.len() <= NAME_TREE_LEAF_LIMIT {
        return name_tree_leaf(&sorted, false);
    }
    let kids = sorted
        .chunks(NAME_TREE_LEAF_LIMIT)
        .map(|chunk| {
            Object::Reference(document.add_object(Object::Dictionary(name_tree_leaf(chunk, true))))
        })
        .collect();
    let mut root = Dictionary::new();
    root.set("Kids", Object::Array(kids));
    root
}

/// 一片叶子：`/Names` 里键与值交替；挂在 /Kids 下面的叶子要带 `/Limits`
fn name_tree_leaf(entries: &[&(Vec<u8>, Object)], with_limits: bool) -> Dictionary {
    let mut names = Vec::with_capacity(entries.len() * 2);
    for (key, dest) in entries {
        names.push(Object::string_literal(key.to_vec()));
        names.push(dest.clone());
    }
    let mut leaf = Dictionary::new();
    leaf.set("Names", Object::Array(names));
    if with_limits && let (Some((first, _)), Some((last, _))) = (entries.first(), entries.last()) {
        leaf.set(
            "Limits",
            Object::Array(vec![
                Object::string_literal(first.to_vec()),
                Object::string_literal(last.to_vec()),
            ]),
        );
    }
    leaf
}

/// `/Dests` 字典：一个名字对一串目的地数组
fn destinations_dict(entries: &[(Vec<u8>, Object)]) -> Dictionary {
    let mut dests = Dictionary::new();
    for (key, dest) in entries {
        dests.set(key.clone(), dest.clone());
    }
    dests
}

/// 保证目录的 `/Names` 下挂着 `/Dests` 名字树（没有就建一个空的根节点），返回树根的对象号。
/// 原来没有命名目的地的文档添的是名字树（比 PDF 1.1 的 `/Dests` 字典通用）
pub fn ensure_names_tree(document: &mut Document) -> Result<ObjectId, String> {
    if let Some(tree_root_id) = dests_tree_root(document) {
        return Ok(tree_root_id);
    }
    let catalog_id = tree::catalog_id(document)?;
    // `/Names` 是间接引用的字典就改它本体；直接写在目录里的（或没有的）改目录
    let names_id = document
        .get_dictionary(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?
        .entry(b"Names")
        .and_then(reference_of);
    let mut names = match names_id {
        Some(names_id) => document
            .get_dictionary(names_id)
            .map_err(|_| "/Names 字典读不出来".to_string())?
            .clone(),
        None => document
            .get_dictionary(catalog_id)
            .map_err(|_| "目录读不出来".to_string())?
            .entry(b"Names")
            .and_then(|names| pages::resolve(document, names))
            .and_then(dict_of)
            .cloned()
            .unwrap_or_default(),
    };
    let mut root = Dictionary::new();
    root.set("Names", Object::Array(Vec::new()));
    let tree_root_id = document.add_object(Object::Dictionary(root));
    names.set("Dests", Object::Reference(tree_root_id));
    match names_id {
        Some(names_id) => {
            *document
                .get_object_mut(names_id)
                .map_err(|_| "/Names 字典读不出来".to_string())? = Object::Dictionary(names);
        }
        None => document
            .get_dictionary_mut(catalog_id)
            .map_err(|_| "目录读不出来".to_string())?
            .set("Names", Object::Dictionary(names)),
    }
    Ok(tree_root_id)
}

/// 把目录 `/Names` 里的某个入口摘掉；`/Names` 空了就连 `/Names` 一起摘
fn remove_names_entry(
    document: &mut Document,
    catalog_id: ObjectId,
    entry: &[u8],
) -> Result<(), String> {
    let names_location = document
        .get_dictionary(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?
        .entry(b"Names")
        .and_then(reference_of);
    match names_location {
        Some(names_id) => {
            let names_dict = document
                .get_dictionary_mut(names_id)
                .map_err(|_| "/Names 字典读不出来".to_string())?;
            names_dict.remove(entry);
            let now_empty = names_dict.is_empty();
            if now_empty {
                document
                    .get_dictionary_mut(catalog_id)
                    .map_err(|_| "目录读不出来".to_string())?
                    .remove(b"Names");
            }
        }
        None => {
            let catalog = document
                .get_dictionary_mut(catalog_id)
                .map_err(|_| "目录读不出来".to_string())?;
            let Some(names) = catalog
                .get_mut(b"Names")
                .ok()
                .and_then(|names| names.as_dict_mut().ok())
            else {
                return Ok(());
            };
            names.remove(entry);
            if names.is_empty() {
                catalog.remove(b"Names");
            }
        }
    }
    Ok(())
}

/// 目录里随页失效的条目：书签按目标页去留，页标签、逻辑文章、结构树整个摘掉；
/// 打开动作落在被摘掉的页上才去掉；表单按页过滤
fn prune_catalog(
    document: &mut Document,
    kept_pages: &[ObjectId],
    all_names: &NamedDestinations,
    kept_set: &HashSet<ObjectId>,
) -> Result<(), String> {
    let catalog_id = tree::catalog_id(document)?;
    // 打开动作：可以是目的地、动作字典或动作数组；落在被摘掉的页上就一并摘掉
    let open_action_page = document
        .get_dictionary(catalog_id)
        .ok()
        .and_then(|catalog| catalog.entry(b"OpenAction"))
        .and_then(|open_action| pages::resolve(document, open_action))
        .and_then(|open_action| open_action_target(document, open_action, all_names));
    let drop_open_action = open_action_page.is_some_and(|page_id| !kept_set.contains(&page_id));

    prune_form_fields(document, kept_pages)?;
    prune_outlines(document, all_names, kept_set)?;

    let catalog = document
        .get_dictionary_mut(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?;
    for entry in [
        b"PageLabels".as_slice(),
        b"StructTreeRoot".as_slice(),
        b"Threads".as_slice(),
    ] {
        catalog.remove(entry);
    }
    if drop_open_action {
        catalog.remove(b"OpenAction");
    }
    Ok(())
}

/// 书签嵌套的层数上限：再深的原样留着，只接进上一层
const MAX_OUTLINE_DEPTH: usize = 64;

/// 书签只留目标页还在保留页上的条目。条目自己没了目标就摘掉，它的子条目提上来接在原位；
/// 各层的 /First /Last /Next /Prev /Count 重新连；一条不剩时把目录里的 /Outlines 摘掉。
/// 没有目的地的条目（只当分组用的标题）照留
fn prune_outlines(
    document: &mut Document,
    all_names: &NamedDestinations,
    kept_set: &HashSet<ObjectId>,
) -> Result<(), String> {
    let catalog_id = tree::catalog_id(document)?;
    let Some(outlines_id) = document
        .get_dictionary(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?
        .entry(b"Outlines")
        .and_then(reference_of)
    else {
        return Ok(());
    };
    let first = document
        .get_dictionary(outlines_id)
        .ok()
        .and_then(|root| root.entry(b"First"))
        .and_then(reference_of);
    let Some(first) = first else {
        // 一条书签都没有（或者根节点读不出来）：这个入口留着没有意义
        return remove_outlines(document, catalog_id);
    };
    let (survivors, visible) = rebuild_outline_level(
        document,
        first,
        outlines_id,
        0,
        all_names,
        kept_set,
        &mut HashSet::new(),
    )?;
    if survivors.is_empty() {
        return remove_outlines(document, catalog_id);
    }
    super::merge::edit_dictionary(document, outlines_id, |root| {
        set_ends(root, &survivors);
        root.set("Count", Object::Integer(visible as i64));
    })
}

/// 从目录里摘掉书签入口（书签对象没人引用了，写出时回收）
fn remove_outlines(document: &mut Document, catalog_id: ObjectId) -> Result<(), String> {
    document
        .get_dictionary_mut(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?
        .remove(b"Outlines");
    Ok(())
}

/// 整理一层书签：沿 /Next 读出这一层的条目，逐个定去留，返回留下的条目（按顺序）与
/// 这一层展开后看得见的条目数（含打开着的下级）
fn rebuild_outline_level(
    document: &mut Document,
    first: ObjectId,
    parent_id: ObjectId,
    depth: usize,
    all_names: &NamedDestinations,
    kept_set: &HashSet<ObjectId>,
    visited: &mut HashSet<ObjectId>,
) -> Result<(Vec<ObjectId>, usize), String> {
    let chain = sibling_chain(document, first, visited);
    if depth >= MAX_OUTLINE_DEPTH {
        return Ok((chain.clone(), chain.len()));
    }
    let mut survivors = Vec::new();
    let mut visible = 0;
    for item_id in chain {
        let Ok(item) = document.get_dictionary(item_id).cloned() else {
            continue;
        };
        let own_page_gone = outline_item_page(document, &item, all_names)
            .is_some_and(|page_id| !kept_set.contains(&page_id));
        let is_open = item
            .entry(b"Count")
            .and_then(integer_of)
            .is_none_or(|count| count >= 0);
        let children = match item.entry(b"First").and_then(reference_of) {
            Some(first_child) => rebuild_outline_level(
                document,
                first_child,
                if own_page_gone { parent_id } else { item_id },
                depth + 1,
                all_names,
                kept_set,
                visited,
            )?,
            None => (Vec::new(), 0),
        };
        let (child_ids, child_visible) = children;
        if own_page_gone {
            // 条目本身摘掉，子条目提上来接在原位；兄弟关系由这一层收尾时重连
            survivors.extend(child_ids);
            visible += child_visible;
            continue;
        }
        if child_ids.is_empty() {
            super::merge::edit_dictionary(document, item_id, |entry| {
                set_ends(entry, &child_ids);
                entry.remove(b"Count");
            })?;
        } else {
            relink_siblings(document, &child_ids, item_id)?;
            let count = child_visible as i64;
            super::merge::edit_dictionary(document, item_id, |entry| {
                set_ends(entry, &child_ids);
                entry.set(
                    "Count",
                    Object::Integer(if is_open { count } else { -count }),
                );
            })?;
        }
        survivors.push(item_id);
        visible += 1 + if is_open { child_visible } else { 0 };
    }
    relink_siblings(document, &survivors, parent_id)?;
    Ok((survivors, visible))
}

/// 沿 /Next 读出同一层的书签条目；成环时第二次遇到就停，读不出字典的停
fn sibling_chain(
    document: &Document,
    first: ObjectId,
    visited: &mut HashSet<ObjectId>,
) -> Vec<ObjectId> {
    let mut chain = Vec::new();
    let mut current = Some(first);
    while let Some(item_id) = current {
        if !visited.insert(item_id) {
            break;
        }
        let Ok(item) = document.get_dictionary(item_id) else {
            break;
        };
        chain.push(item_id);
        current = item.entry(b"Next").and_then(reference_of);
    }
    chain
}

/// 书签条目的目的地落在哪一页；没有目的地、或目的地不是跳到本文档某页的，是 None
fn outline_item_page(
    document: &Document,
    item: &Dictionary,
    all_names: &NamedDestinations,
) -> Option<ObjectId> {
    if let Some(dest) = item.entry(b"Dest") {
        return destination_page(document, dest, all_names);
    }
    let action = item
        .entry(b"A")
        .and_then(|action| pages::resolve(document, action))
        .and_then(dict_of)?;
    let is_local_goto = action
        .entry(b"S")
        .and_then(name_of)
        .is_some_and(|action_type| action_type == b"GoTo");
    is_local_goto
        .then(|| action.entry(b"D"))
        .flatten()
        .and_then(|dest| destination_page(document, dest, all_names))
}

/// 一层条目的首尾（空了就去掉）
fn set_ends(dictionary: &mut Dictionary, chain: &[ObjectId]) {
    match (chain.first(), chain.last()) {
        (Some(first), Some(last)) => {
            dictionary.set("First", Object::Reference(*first));
            dictionary.set("Last", Object::Reference(*last));
        }
        _ => {
            dictionary.remove(b"First");
            dictionary.remove(b"Last");
        }
    }
}

/// 同一层的条目按给定顺序重新连 /Next /Prev，/Parent 都指到 `parent_id`
fn relink_siblings(
    document: &mut Document,
    chain: &[ObjectId],
    parent_id: ObjectId,
) -> Result<(), String> {
    for (position, item_id) in chain.iter().enumerate() {
        let next = chain.get(position + 1).copied();
        let previous = position
            .checked_sub(1)
            .and_then(|index| chain.get(index))
            .copied();
        super::merge::edit_dictionary(document, *item_id, |entry| {
            entry.set("Parent", Object::Reference(parent_id));
            for (key, target) in [(b"Next".as_slice(), next), (b"Prev".as_slice(), previous)] {
                match target {
                    Some(target) => entry.set(key, Object::Reference(target)),
                    None => {
                        entry.remove(key);
                    }
                }
            }
        })?;
    }
    Ok(())
}

/// 打开动作最终落在哪一页。动作数组（顺序执行的几个动作，第一项不是页面）不追，算 None
fn open_action_target(
    document: &Document,
    open_action: &Object,
    kept_names: &NamedDestinations,
) -> Option<ObjectId> {
    match open_action {
        // 目的地数组的第一项是页面的间接引用；动作数组的第一项解出来是动作字典
        Object::Array(items) => {
            let first = pages::resolve(document, items.first()?)?;
            let is_page = match first.as_dict() {
                Ok(first_dict) => {
                    first_dict
                        .entry(b"Type")
                        .and_then(name_of)
                        .is_some_and(|entry_type| entry_type == b"Page")
                        || (first_dict.has(b"Parent") && !first_dict.has(b"S"))
                }
                Err(_) => false,
            };
            is_page
                .then(|| destination_page(document, open_action, kept_names))
                .flatten()
        }
        Object::Dictionary(action) => action
            .entry(b"D")
            .and_then(|dest| destination_page(document, dest, kept_names)),
        dest => destination_page(document, dest, kept_names),
    }
}

/// 表单字段只留小部件还在页面上的：字段树的子节点可以是子字段，也可以是小部件注释，
/// 一个字段（含它下面所有小部件）全都不在保留页上时摘掉；一个不剩时把 /AcroForm 整个摘掉
fn prune_form_fields(document: &mut Document, kept_pages: &[ObjectId]) -> Result<(), String> {
    let live_annotations: HashSet<ObjectId> = kept_pages
        .iter()
        .filter_map(|page_id| page_annotations(document, *page_id))
        .flat_map(|(_, annotations)| annotations)
        .filter_map(|annotation| reference_of(&annotation))
        .collect();
    let catalog_id = tree::catalog_id(document)?;
    let Some(acro_form_id) = document
        .get_dictionary(catalog_id)
        .map_err(|_| "目录读不出来".to_string())?
        .entry(b"AcroForm")
        .and_then(reference_of)
    else {
        // 写在目录里面的 /AcroForm（多数文件如此）：整个字段数组都在这一个字典里
        let acro_form = document
            .get_dictionary(catalog_id)
            .ok()
            .and_then(|catalog| catalog.entry(b"AcroForm"))
            .and_then(|acro_form| pages::resolve(document, acro_form))
            .and_then(dict_of)
            .cloned();
        let Some(mut acro_form) = acro_form else {
            return Ok(());
        };
        return finish_form_prune(
            document,
            catalog_id,
            None,
            &mut acro_form,
            &live_annotations,
        );
    };
    let Ok(mut acro_form) = document.get_dictionary(acro_form_id).cloned() else {
        return Ok(());
    };
    finish_form_prune(
        document,
        catalog_id,
        Some(acro_form_id),
        &mut acro_form,
        &live_annotations,
    )
}

/// 过滤字段数组并把结果写回（间接引用的 AcroForm 改它本体，否则改目录里的那份）
fn finish_form_prune(
    document: &mut Document,
    catalog_id: ObjectId,
    acro_form_id: Option<ObjectId>,
    acro_form: &mut Dictionary,
    live_annotations: &HashSet<ObjectId>,
) -> Result<(), String> {
    let Some(fields) = acro_form
        .entry(b"Fields")
        .and_then(|fields| pages::resolve(document, fields))
        .and_then(array_of)
        .cloned()
    else {
        return Ok(());
    };
    let survivors: Vec<Object> = fields
        .into_iter()
        .filter(|field| {
            field_tree_survives(document, field, live_annotations, 0, &mut HashSet::new())
        })
        .collect();
    if survivors.is_empty() {
        document
            .get_dictionary_mut(catalog_id)
            .map_err(|_| "目录读不出来".to_string())?
            .remove(b"AcroForm");
        return Ok(());
    }
    acro_form.set("Fields", Object::Array(survivors));
    match acro_form_id {
        Some(acro_form_id) => {
            *document
                .get_object_mut(acro_form_id)
                .map_err(|_| "AcroForm 读不出来".to_string())? =
                Object::Dictionary(acro_form.clone());
        }
        None => {
            document
                .get_dictionary_mut(catalog_id)
                .map_err(|_| "目录读不出来".to_string())?
                .set("AcroForm", Object::Dictionary(acro_form.clone()));
        }
    }
    Ok(())
}

/// 这个字段（连同它的子字段与小部件）还有没有留在页面上的小部件。
/// 不挂在页面上的字段（隐藏域、签名域这种没有小部件的）照留
fn field_tree_survives(
    document: &Document,
    field: &Object,
    live_annotations: &HashSet<ObjectId>,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
) -> bool {
    if depth > MAX_FIELD_DEPTH {
        return true;
    }
    if let Ok(field_id) = field.as_reference() {
        if live_annotations.contains(&field_id) {
            return true;
        }
        if !visited.insert(field_id) {
            return false;
        }
    }
    let Some(field_dict) = pages::resolve(document, field).and_then(dict_of) else {
        return true;
    };
    if let Some(kids) = field_dict
        .entry(b"Kids")
        .and_then(|kids| pages::resolve(document, kids))
        .and_then(array_of)
    {
        return kids
            .iter()
            .any(|kid| field_tree_survives(document, kid, live_annotations, depth + 1, visited));
    }
    // 叶子：自己是小部件注释（有 /Rect）却不在任何保留页上 → 已经随页面被摘掉
    !field_dict.has(b"Rect")
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{load, serialize};
    use super::*;

    /// 三页文档：第 1 页两条链接（指向第 3 页的显式目的地、命名目的地 third-page）、
    /// 一个网址链接；目录带 /Dests 字典、/Names /Dests 名字树（同一个名字两处都有，字典先命中）、
    /// 页标签、一棵书签树：
    ///
    /// ```text
    /// A（第 1 页）→ B（第 2 页，展开着子条目）→ C（没有目的地，只当分组；收着子条目）
    ///                 └ B1（第 3 页）            └ C1（名字 third-page：字典先命中 → 第 2 页）
    /// ```
    fn link_doc() -> Document {
        // 对象号 = 下标 + 1；20（/Dests 字典）在下面用代码填
        let mut bodies = ["<< >>"; 44];
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R /Dests 20 0 R /Names << /Dests 21 0 R >> /OpenAction [7 0 R /Fit] /Outlines 30 0 R /PageLabels 31 0 R >>";
        bodies[1] = "<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R] /Count 3 >>";
        bodies[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots 10 0 R >>";
        bodies[4] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[6] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[9] = "[11 0 R 12 0 R 13 0 R]";
        // 指向第 3 页的显式目的地链接
        bodies[10] = "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /A << /S /GoTo /D [7 0 R /XYZ null null null] >> >>";
        // 命名目的地链接
        bodies[11] = "<< /Type /Annot /Subtype /Link /Rect [0 20 10 30] /Dest (third-page) >>";
        // 网址链接：永远不动
        bodies[12] = "<< /Type /Annot /Subtype /Link /Rect [0 40 10 50] /A << /S /URI /URI (https://example.com) >> >>";
        // 名字树的叶子：键与值交替
        bodies[20] = "<< /Names [(first-page) [3 0 R /Fit] (third-page) [7 0 R /Fit]] /Kids [] >>";
        // 书签根的 /Count 是展开后看得见的条目数：A、B、B1、C（C 收着，C1 不算）
        bodies[29] = "<< /Type /Outlines /First 40 0 R /Last 42 0 R /Count 4 >>";
        bodies[30] = "<< /Nums [] >>";
        bodies[39] = "<< /Title (A) /Parent 30 0 R /Next 41 0 R /Dest [3 0 R /Fit] >>";
        bodies[40] = "<< /Title (B) /Parent 30 0 R /Prev 40 0 R /Next 42 0 R /First 43 0 R /Last 43 0 R /Count 1 /Dest [5 0 R /Fit] >>";
        bodies[41] =
            "<< /Title (C) /Parent 30 0 R /Prev 41 0 R /First 44 0 R /Last 44 0 R /Count -1 >>";
        bodies[42] = "<< /Title (B1) /Parent 41 0 R /Dest [7 0 R /Fit] >>";
        bodies[43] = "<< /Title (C1) /Parent 42 0 R /Dest (third-page) >>";
        let mut document = load(&serialize(&bodies));
        // /Dests 字典：third-page 指向第 2 页（与名字树里的不同——字典先命中）
        let mut dests = Dictionary::new();
        dests.set(
            b"third-page".to_vec(),
            Object::Array(vec![
                Object::Reference((5, 0)),
                Object::Name(b"Fit".to_vec()),
            ]),
        );
        *document.get_object_mut((20, 0)).expect("对象 20") = Object::Dictionary(dests);
        document
    }

    /// 三页文档，书签四层嵌套：X、Y（都指第 2 页）→ Z（第 3 页）→ W（第 1 页）
    fn nested_outline_doc() -> Document {
        let mut bodies = ["<< >>"; 23];
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R /Outlines 10 0 R >>";
        bodies[1] = "<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R] /Count 3 >>";
        bodies[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[4] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[6] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[9] = "<< /Type /Outlines /First 20 0 R /Last 20 0 R /Count 4 >>";
        bodies[19] = "<< /Title (X) /Parent 10 0 R /Dest [5 0 R /Fit] /First 21 0 R /Last 21 0 R /Count 3 >>";
        bodies[20] = "<< /Title (Y) /Parent 20 0 R /Dest [5 0 R /Fit] /First 22 0 R /Last 22 0 R /Count 2 >>";
        bodies[21] = "<< /Title (Z) /Parent 21 0 R /Dest [7 0 R /Fit] /First 23 0 R /Last 23 0 R /Count 1 >>";
        bodies[22] = "<< /Title (W) /Parent 22 0 R /Dest [3 0 R /Fit] >>";
        load(&serialize(&bodies))
    }

    /// 书签根（目录里没有书签入口了就是 None）
    fn outline_root(document: &Document) -> Option<Dictionary> {
        let root_id = catalog_of(document)?
            .entry(b"Outlines")
            .and_then(reference_of)?;
        document.get_dictionary(root_id).ok().cloned()
    }

    /// 书签根下第一层的条目，按顺序
    fn top_level(document: &Document) -> Vec<ObjectId> {
        children_of(document, outline_root(document).expect("书签根"))
    }

    /// 一个书签节点下的条目，沿 /Next 读出来
    fn children_of(document: &Document, node: Dictionary) -> Vec<ObjectId> {
        let mut visited = HashSet::new();
        let mut chain = Vec::new();
        let mut current = node.entry(b"First").and_then(reference_of);
        while let Some(item_id) = current {
            if !visited.insert(item_id) {
                break;
            }
            chain.push(item_id);
            current = document
                .get_dictionary(item_id)
                .expect("书签条目")
                .entry(b"Next")
                .and_then(reference_of);
        }
        chain
    }

    /// 书签条目的父节点、/Prev、/Next
    fn links_of(
        document: &Document,
        item_id: ObjectId,
    ) -> (ObjectId, Option<ObjectId>, Option<ObjectId>) {
        let item = document.get_dictionary(item_id).expect("书签条目");
        let parent = item.entry(b"Parent").and_then(reference_of);
        (
            parent.unwrap_or((0, 0)),
            item.entry(b"Prev").and_then(reference_of),
            item.entry(b"Next").and_then(reference_of),
        )
    }

    /// 书签节点的子条目首尾与 /Count，写成一行（没有的项不出）
    fn node_summary(document: &Document, node_id: ObjectId) -> String {
        let node = document.get_dictionary(node_id).expect("书签节点");
        let mut parts = Vec::new();
        for key in [b"First".as_slice(), b"Last".as_slice()] {
            if let Some(child) = node.entry(key).and_then(reference_of) {
                parts.push(format!(
                    "{}={}",
                    String::from_utf8_lossy(key).to_lowercase(),
                    child.0
                ));
            }
        }
        if let Some(count) = node.entry(b"Count").and_then(integer_of) {
            parts.push(format!("count={count}"));
        }
        parts.join(" ")
    }

    fn annots_of(document: &Document, page_id: ObjectId) -> Vec<ObjectId> {
        page_annotations(document, page_id)
            .expect("注释数组")
            .1
            .iter()
            .filter_map(reference_of)
            .collect()
    }

    #[test]
    fn named_destinations_read_both_forms() {
        let document = link_doc();
        let names = read_named_destinations(&document);
        assert_eq!(names.len(), 3);
        assert_eq!(names[0].0, b"third-page");
        // 字典先命中：third-page 指向第 2 页，不是名字树里的第 3 页
        assert_eq!(
            destination_page(
                &document,
                &Object::String(b"third-page".to_vec(), lopdf::StringFormat::Literal),
                &names
            ),
            Some((5, 0))
        );
        assert_eq!(
            destination_page(&document, &Object::Name(b"first-page".to_vec()), &names),
            Some((3, 0))
        );
        assert_eq!(
            destination_page(&document, &Object::Name(b"no-such".to_vec()), &names),
            None
        );
        // 显式写法
        let explicit = Object::Array(vec![
            Object::Reference((7, 0)),
            Object::Name(b"XYZ".to_vec()),
        ]);
        assert_eq!(destination_page(&document, &explicit, &names), Some((7, 0)));
    }

    /// 名字树根节点里的条目：(键字节, 值)
    fn leaf_entries(document: &Document, node_id: ObjectId) -> Vec<(Vec<u8>, i64)> {
        let node = document.get_dictionary(node_id).expect("节点");
        let names = array_of(node.entry(b"Names").expect("带 /Names")).expect("数组");
        names
            .chunks(2)
            .map(|pair| {
                let key = match &pair[0] {
                    Object::String(key, _) => key.clone(),
                    other => panic!("名字树的键应当是字符串: {other:?}"),
                };
                let Object::Integer(value) = pair[1] else {
                    panic!("值: {:?}", pair[1]);
                };
                (key, value)
            })
            .collect()
    }

    #[test]
    fn name_tree_keys_are_sorted_strings() {
        let mut document = load(&serialize(&["<< >>", "<< >>"]));
        // 乱着给、还带一个重名的：按字节升序写，重名只留一个
        let entries: NamedDestinations = vec![
            (b"zeta".to_vec(), Object::Integer(3)),
            (b"alpha".to_vec(), Object::Integer(1)),
            (b"alpha".to_vec(), Object::Integer(9)),
            (b"mid".to_vec(), Object::Integer(2)),
        ];
        let root = build_name_tree(&mut document, &entries);
        assert!(!root.has(b"Kids"));
        let Object::Array(names) = root.entry(b"Names").expect("带 /Names") else {
            panic!("不是数组");
        };
        // 少于上限：只有根节点一个，不带 /Limits
        assert_eq!(names.len(), 6);
        assert!(!root.has(b"Limits"));
        let root_id = document.add_object(Object::Dictionary(root));
        assert_eq!(
            leaf_entries(&document, root_id),
            [
                (b"alpha".to_vec(), 1),
                (b"mid".to_vec(), 2),
                (b"zeta".to_vec(), 3)
            ]
        );
    }

    #[test]
    fn big_name_tree_splits_into_leaves_with_limits() {
        let mut document = load(&serialize(&["<< >>", "<< >>"]));
        let entries: NamedDestinations = (0..(NAME_TREE_LEAF_LIMIT * 2 + 3))
            .map(|idx| {
                (
                    format!("key-{idx:04}").into_bytes(),
                    Object::Integer(idx as i64),
                )
            })
            .collect();
        let root = build_name_tree(&mut document, &entries);
        let kids = array_of(root.entry(b"Kids").expect("带 /Kids"))
            .expect("数组")
            .clone();
        assert_eq!(kids.len(), 3);
        let mut all = Vec::new();
        for kid in &kids {
            let kid_id = reference_of(kid).expect("引用");
            let node = document.get_dictionary(kid_id).expect("叶子");
            let limits = array_of(node.entry(b"Limits").expect("带 /Limits")).expect("数组");
            let first = leaf_entries(&document, kid_id);
            let last = first.last().expect("非空").0.clone();
            let limit_key = |limit: &Object| match limit {
                Object::String(key, _) => key.clone(),
                other => panic!("Limits 是字符串: {other:?}"),
            };
            assert_eq!(limit_key(&limits[0]), first[0].0);
            assert_eq!(limit_key(&limits[1]), last);
            all.extend(first);
        }
        assert_eq!(all.len(), entries.len());
        assert!(
            all.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "整棵树的键升序"
        );
    }

    #[test]
    fn names_match_across_encodings() {
        let names: NamedDestinations = vec![
            // UTF-16BE 带 BOM 的「第页」
            (vec![0xFE, 0xFF, 0x7B, 0x2C, 0x98, 0x75], Object::Null),
            (b"plain".to_vec(), Object::Null),
        ];
        assert_eq!(lookup_name(&names, "第页".as_bytes()).map(|_| ()), Some(()));
        assert_eq!(lookup_name(&names, b"plain").map(|_| ()), Some(()));
        assert_eq!(lookup_name(&names, b"missing"), None);
    }

    #[test]
    fn extract_keeps_live_links_and_drops_dead_ones() {
        let mut document = link_doc();
        // 只留第 1 页：两条本地链接的目标页都没了，网址链接留着
        let removed = prune_after_extract(&mut document, &[(3, 0)]).expect("收尾");
        assert_eq!(removed, 2);
        assert_eq!(annots_of(&document, (3, 0)), vec![(13, 0)]);
        // 字典里的 third-page 指向被摘掉的第 2 页：字典空了，入口整个摘掉
        // 名字树里只剩落在第 1 页上的 first-page（重新搭成一个节点，键是字符串）
        assert_eq!(
            keys_of(&read_named_destinations(&document)),
            [b"first-page".to_vec()]
        );
        let catalog = catalog_of(&document).expect("目录");
        assert!(!catalog.has(b"Dests"));
        assert!(catalog.has(b"Names"));
        // 页标签、落在被摘掉的页上的打开动作去掉
        assert!(!catalog.has(b"PageLabels"));
        assert!(!catalog.has(b"OpenAction"));
        // 书签：A（第 1 页）留着；B（第 2 页）摘掉，它的子条目 B1（第 3 页）跟着留不住；
        // C 没有目的地、照留，子条目 C1（名字 third-page：字典先命中 → 第 2 页）摘掉，C 不再是父条目
        assert_eq!(top_level(&document), [(40, 0), (42, 0)]);
        assert_eq!(node_summary(&document, (30, 0)), "first=40 last=42 count=2");
        assert_eq!(links_of(&document, (40, 0)), ((30, 0), None, Some((42, 0))));
        assert_eq!(links_of(&document, (42, 0)), ((30, 0), Some((40, 0)), None));
        assert_eq!(node_summary(&document, (42, 0)), "");
    }

    #[test]
    fn extract_keeps_links_whose_target_page_stays() {
        let mut document = link_doc();
        // 留第 1、2 页：显式指向第 3 页的链接没了；命名链接指向第 2 页（字典先命中），留着
        let removed = prune_after_extract(&mut document, &[(3, 0), (5, 0)]).expect("收尾");
        assert_eq!(removed, 1);
        assert_eq!(annots_of(&document, (3, 0)), vec![(12, 0), (13, 0)]);
        // 两种写法各留各的：字典里的 third-page（指向第 2 页）、名字树里的 first-page；
        // 名字树里那个指向第 3 页的 third-page 摘掉
        assert_eq!(
            keys_of(&read_legacy_destinations(&document)),
            [b"third-page".to_vec()]
        );
        assert_eq!(
            keys_of(&read_name_tree(&document)),
            [b"first-page".to_vec()]
        );
        let catalog = catalog_of(&document).expect("目录");
        assert!(catalog.has(b"Dests"));
        assert!(catalog.has(b"Names"));
        assert!(!catalog.has(b"OpenAction"));
        // 书签：A、B 留着，B 的子条目 B1（第 3 页）摘掉，B 不再是父条目；
        // C 与它收着的子条目 C1（第 2 页）原样
        assert_eq!(top_level(&document), [(40, 0), (41, 0), (42, 0)]);
        assert_eq!(node_summary(&document, (30, 0)), "first=40 last=42 count=3");
        assert_eq!(node_summary(&document, (41, 0)), "");
        assert_eq!(
            node_summary(&document, (42, 0)),
            "first=44 last=44 count=-1"
        );
        assert_eq!(
            links_of(&document, (41, 0)),
            ((30, 0), Some((40, 0)), Some((42, 0)))
        );
        assert_eq!(links_of(&document, (44, 0)), ((42, 0), None, None));
    }

    #[test]
    fn extract_keeping_every_page_leaves_bookmarks_alone() {
        let original = link_doc();
        let mut document = original.clone();
        prune_after_extract(&mut document, &[(3, 0), (5, 0), (7, 0)]).expect("收尾");
        assert_eq!(top_level(&document), [(40, 0), (41, 0), (42, 0)]);
        for node_id in [(30, 0), (40, 0), (41, 0), (42, 0), (43, 0), (44, 0)] {
            assert_eq!(
                document.get_object(node_id).expect("书签对象"),
                original.get_object(node_id).expect("书签对象"),
                "书签对象 {node_id:?} 不该动"
            );
        }
    }

    #[test]
    fn extract_promotes_the_surviving_grandchildren_of_dropped_bookmarks() {
        // 留第 1、3 页：X、Y（第 2 页）摘掉，Z（第 3 页）一路提到顶层，它的子条目 W（第 1 页）跟着
        let mut document = nested_outline_doc();
        prune_after_extract(&mut document, &[(3, 0), (7, 0)]).expect("收尾");
        assert_eq!(top_level(&document), [(22, 0)]);
        assert_eq!(node_summary(&document, (10, 0)), "first=22 last=22 count=2");
        assert_eq!(links_of(&document, (22, 0)), ((10, 0), None, None));
        assert_eq!(node_summary(&document, (22, 0)), "first=23 last=23 count=1");
        assert_eq!(links_of(&document, (23, 0)), ((22, 0), None, None));
    }

    #[test]
    fn extract_closes_a_bookmark_whose_children_all_drop() {
        // 只留第 3 页：X、Y 摘掉，Z 提到顶层，W（第 1 页）摘掉，Z 不再是父条目
        let mut document = nested_outline_doc();
        prune_after_extract(&mut document, &[(7, 0)]).expect("收尾");
        assert_eq!(top_level(&document), [(22, 0)]);
        assert_eq!(node_summary(&document, (10, 0)), "first=22 last=22 count=1");
        assert_eq!(node_summary(&document, (22, 0)), "");
    }

    #[test]
    fn extract_drops_the_outline_entry_when_no_bookmark_survives() {
        // 只留第 1 页：X、Y、Z 全摘掉，W（第 1 页）一路提到顶层——还剩一条
        let mut document = nested_outline_doc();
        prune_after_extract(&mut document, &[(3, 0)]).expect("收尾");
        assert_eq!(top_level(&document), [(23, 0)]);
        assert_eq!(links_of(&document, (23, 0)), ((10, 0), None, None));

        // 一条都不剩（书签指着第 2 页，只留第 1 页）：目录里的书签入口摘掉
        let mut bodies = ["<< >>"; 11];
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R /Outlines 10 0 R >>";
        bodies[1] = "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>";
        bodies[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[4] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>";
        bodies[9] = "<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 1 >>";
        bodies[10] = "<< /Title (V) /Parent 10 0 R /Dest [5 0 R /Fit] >>";
        let mut document = load(&serialize(&bodies));
        prune_after_extract(&mut document, &[(3, 0)]).expect("收尾");
        assert!(!catalog_of(&document).expect("目录").has(b"Outlines"));

        // 原来就是空的（没有 /First）：入口同样摘掉
        let mut document = nested_outline_doc();
        let mut root = document.get_dictionary((10, 0)).expect("书签根").clone();
        root.remove(b"First");
        root.remove(b"Last");
        *document.get_object_mut((10, 0)).expect("书签根") = Object::Dictionary(root);
        prune_after_extract(&mut document, &[(3, 0), (5, 0), (7, 0)]).expect("收尾");
        assert!(!catalog_of(&document).expect("目录").has(b"Outlines"));
    }

    #[test]
    fn extract_stops_at_a_cycle_in_the_outline_chain() {
        // /Next 连成环（A → B → A）：第二次遇到就停，不死循环；B 成了这一层的末尾
        let mut document = link_doc();
        document
            .get_dictionary_mut((41, 0))
            .expect("B")
            .set("Next", Object::Reference((40, 0)));
        prune_after_extract(&mut document, &[(3, 0), (5, 0), (7, 0)]).expect("收尾");
        assert_eq!(top_level(&document), [(40, 0), (41, 0)]);
        assert_eq!(links_of(&document, (41, 0)), ((30, 0), Some((40, 0)), None));
    }

    #[test]
    fn extract_drops_the_open_action_on_a_removed_page() {
        // 只留第 3 页：打开动作（指向第 3 页）留着；字典里的目的地都不落在第 3 页上（入口摘掉），
        // 名字树里的 third-page 本来就指向第 3 页，留着
        let mut document = link_doc();
        prune_after_extract(&mut document, &[(7, 0)]).expect("收尾");
        let catalog = catalog_of(&document).expect("目录");
        assert!(catalog.has(b"OpenAction"));
        assert!(!catalog.has(b"Dests"));
        assert!(catalog.has(b"Names"));
        // 书签：A 摘掉；B 摘掉，它的子条目 B1（第 3 页）提到顶层；C 照留，C1（第 2 页）摘掉
        assert_eq!(top_level(&document), [(43, 0), (42, 0)]);
        assert_eq!(node_summary(&document, (30, 0)), "first=43 last=42 count=2");
        assert_eq!(links_of(&document, (43, 0)), ((30, 0), None, Some((42, 0))));
        assert_eq!(links_of(&document, (42, 0)), ((30, 0), Some((43, 0)), None));
        let names = read_named_destinations(&document);
        assert_eq!(keys_of(&names), [b"third-page".to_vec()]);
        assert_eq!(destination_page(&document, &names[0].1, &[]), Some((7, 0)));

        // 动作数组写法的打开动作：第一项是动作字典，不是目的地，不动
        let mut document = link_doc();
        let mut action = Dictionary::new();
        action.set("S", Object::Name(b"GoTo".to_vec()));
        action.set(
            "D",
            Object::Array(vec![
                Object::Reference((3, 0)),
                Object::Name(b"Fit".to_vec()),
            ]),
        );
        document.catalog_mut().expect("目录").set(
            "OpenAction",
            Object::Array(vec![Object::Dictionary(action)]),
        );
        prune_after_extract(&mut document, &[(7, 0)]).expect("收尾");
        assert!(document.catalog().expect("目录").has(b"OpenAction"));
    }

    /// 目的地列表里各个键的原文
    fn keys_of(names: &NamedDestinations) -> Vec<Vec<u8>> {
        names.iter().map(|(key, _)| key.clone()).collect()
    }

    #[test]
    fn form_fields_without_live_widgets_are_dropped() {
        // 对象号 = 下标 + 1：两个页面各挂一个小部件，表单字段里还有隐藏域与单选组
        let mut bodies = ["<< >>"; 15];
        bodies[0] = "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [10 0 R 11 0 R 12 0 R 13 0 R] >> >>";
        bodies[1] = "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>";
        bodies[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [10 0 R] >>";
        bodies[4] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [11 0 R] >>";
        // 第 1 页上的文本框：留
        bodies[9] =
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [0 0 10 10] /P 3 0 R >>";
        // 第 2 页上的文本框：随页摘掉
        bodies[10] =
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (gone) /Rect [0 0 10 10] /P 5 0 R >>";
        // 没有小部件的隐藏域：照留
        bodies[11] = "<< /FT /Tx /T (hidden) /V (x) >>";
        // 单选组的父字段：子小部件都不在了，整组摘掉
        bodies[12] = "<< /FT /Btn /T (radio) /Kids [14 0 R] >>";
        bodies[13] = "<< /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /P 5 0 R >>";
        let form_doc = || load(&serialize(&bodies));
        let mut document = form_doc();
        prune_after_extract(&mut document, &[(3, 0)]).expect("收尾");
        let catalog = document.catalog().expect("目录");
        let fields = catalog
            .get(b"AcroForm")
            .expect("表单还在")
            .as_dict()
            .expect("字典")
            .get(b"Fields")
            .expect("字段数组")
            .as_array()
            .expect("数组")
            .clone();
        let field_ids: Vec<ObjectId> = fields.iter().filter_map(reference_of).collect();
        assert_eq!(field_ids, vec![(10, 0), (12, 0)]);

        // 只留第 2 页：11 号小部件在（14 号不在页面的注释里，13 号整组摘掉），隐藏域照留
        let mut document = form_doc();
        prune_after_extract(&mut document, &[(5, 0)]).expect("收尾");
        let fields = catalog_of(&document)
            .and_then(|catalog| catalog.entry(b"AcroForm"))
            .and_then(dict_of)
            .and_then(|acro_form| acro_form.entry(b"Fields"))
            .and_then(array_of)
            .expect("字段数组")
            .clone();
        let field_ids: Vec<ObjectId> = fields.iter().filter_map(reference_of).collect();
        assert_eq!(field_ids, vec![(11, 0), (12, 0)]);

        // 一个字段都不剩的时候，/AcroForm 整个摘掉
        let mut document = form_doc();
        let mut only_one = Dictionary::new();
        only_one.set("Fields", Object::Array(vec![Object::Reference((10, 0))]));
        document
            .catalog_mut()
            .expect("目录")
            .set("AcroForm", Object::Dictionary(only_one));
        prune_after_extract(&mut document, &[(5, 0)]).expect("收尾");
        assert!(!document.catalog().expect("目录").has(b"AcroForm"));
    }
}
