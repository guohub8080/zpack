//! lopdf 的取值方法（`as_dict` 这些）都返回 `Result`，错误里带类型详情。这里只问「是不是这种类型」，
//! 取成 `Option` 给链式判断用——读的是别人手里的文件，类型不对就是不对，不关心它实际是什么

use lopdf::{Dictionary, Document, Object, ObjectId};

/// 文档的目录（读不出来就是 None）
pub fn catalog_of(document: &Document) -> Option<&Dictionary> {
    document.catalog().ok()
}

/// `Dictionary::get` 的 Option 版：只问「有没有这个条目」，不关心类型不对时它实际是什么
pub trait DictEntry {
    fn entry(&self, key: &[u8]) -> Option<&Object>;
}

impl DictEntry for Dictionary {
    fn entry(&self, key: &[u8]) -> Option<&Object> {
        self.get(key).ok()
    }
}

/// 字典
pub fn dict_of(object: &Object) -> Option<&Dictionary> {
    object.as_dict().ok()
}

/// 数组
pub fn array_of(object: &Object) -> Option<&Vec<Object>> {
    object.as_array().ok()
}

/// 名称（`/Fit` 这样的）
pub fn name_of(object: &Object) -> Option<&[u8]> {
    object.as_name().ok()
}

/// 间接引用
pub fn reference_of(object: &Object) -> Option<ObjectId> {
    object.as_reference().ok()
}

/// 整数
pub fn integer_of(object: &Object) -> Option<i64> {
    object.as_i64().ok()
}

/// 布尔
pub fn boolean_of(object: &Object) -> Option<bool> {
    object.as_bool().ok()
}
