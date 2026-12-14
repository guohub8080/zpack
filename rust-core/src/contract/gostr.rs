//! Go 的 `string` 在 Rust 里的对应物：任意字节串。
//!
//! 归档里的条目名可能不是合法 UTF-8（标了 UTF-8 标志但字节非法的畸形归档）。名字要原样
//! 落到文件系统上才不丢信息，`String` 装不下，所以归档管线里的条目名统一用 [`GoStr`]，
//! 到出口再各取所需：文件系统用原始字节（[`GoStr::to_os_string`]），文案与 JSON 用有损
//! 文本（[`GoStr::lossy_text`]）——对外输出恒为合法 UTF-8。

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::ops::Deref;

/// Go 的 `string`：任意字节串
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GoStr(Vec<u8>);

impl GoStr {
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        GoStr(bytes.into())
    }

    /// 合法 UTF-8 的文本
    pub fn from_utf8(text: impl Into<String>) -> Self {
        GoStr(text.into().into_bytes())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 合法 UTF-8 时借用为 `&str`
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    /// 给人看（或对外输出）的文本：每个非法字节换成一个 U+FFFD。标准库的
    /// `from_utf8_lossy` 会把「截断的多字节序列」合并成一个替换字符，这里逐字节替换
    pub fn lossy_text(&self) -> String {
        decode_lossy(&self.0)
    }

    /// 文件系统路径：Unix 用原始字节；Windows 逐码点转成 UTF-16（非法字节换 U+FFFD）
    pub fn to_os_string(&self) -> OsString {
        bytes_to_os_string(&self.0)
    }

    /// `filepath.Join(self, child)` 之后按 `/` 归一
    pub fn join(&self, child: &GoStr) -> GoStr {
        let mut joined = self.0.clone();
        joined.push(b'/');
        joined.extend_from_slice(&child.0);
        GoStr::from_bytes(crate::contract::gopath::clean_bytes(&joined))
    }
}

/// 逐码点的有损 UTF-8 解码：非法字节出一个 U+FFFD、前进 1
pub fn decode_lossy(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        match crate::contract::gotext::decode_rune(&bytes[idx..]) {
            Some((character, width)) => {
                out.push(character);
                idx += width;
            }
            None => {
                out.push('\u{fffd}');
                idx += 1;
            }
        }
    }
    out
}

/// 字节串转文件系统路径（见 [`GoStr::to_os_string`]）
pub fn bytes_to_os_string(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        OsString::from_vec(bytes.to_vec())
    }
    #[cfg(not(unix))]
    {
        OsString::from(decode_lossy(bytes))
    }
}

/// 文件系统路径转 Go 字符串（读目录、`read_link` 这类产出）
pub fn os_str_to_bytes(text: &OsStr) -> GoStr {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        GoStr::from_bytes(text.as_bytes())
    }
    #[cfg(not(unix))]
    {
        GoStr::from_utf8(text.to_string_lossy().into_owned())
    }
}

impl Deref for GoStr {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for GoStr {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// 有损呈现（调试与文案拼接用）
impl fmt::Display for GoStr {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.lossy_text())
    }
}

impl From<&str> for GoStr {
    fn from(text: &str) -> Self {
        GoStr(text.as_bytes().to_vec())
    }
}

impl From<String> for GoStr {
    fn from(text: String) -> Self {
        GoStr(text.into_bytes())
    }
}

impl From<Vec<u8>> for GoStr {
    fn from(bytes: Vec<u8>) -> Self {
        GoStr(bytes)
    }
}

impl From<&[u8]> for GoStr {
    fn from(bytes: &[u8]) -> Self {
        GoStr(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 原始字节进出不改样；有损解码按字节替换
    #[test]
    fn raw_bytes_round_trip() {
        let raw = GoStr::from_bytes(vec![b'a', 0xd6, 0xd0, 0xff]);
        assert_eq!(raw.as_bytes(), &[b'a', 0xd6, 0xd0, 0xff]);
        assert_eq!(raw.as_str(), None);
        assert_eq!(GoStr::from("中.txt").as_str(), Some("中.txt"));
        // d6 / d0 / ff 各自成不了合法序列：逐字节替换，出三个
        assert_eq!(raw.lossy_text(), "a\u{fffd}\u{fffd}\u{fffd}");
        // 截断的三字节序列：出两个替换字符
        assert_eq!(decode_lossy(&[0xe2, 0x82]), "\u{fffd}\u{fffd}");
        assert_eq!(decode_lossy(&[0xe2, 0x82, 0xac]), "€");
        assert_eq!(
            format!("写出 {raw} 失败"),
            "写出 a\u{fffd}\u{fffd}\u{fffd} 失败"
        );
    }

    /// 路径拼接按 `filepath.Join` 归一
    #[test]
    fn join_normalizes() {
        let root = GoStr::from("/tmp/out");
        assert_eq!(
            root.join(&GoStr::from("a/b.txt")).as_str(),
            Some("/tmp/out/a/b.txt")
        );
        assert_eq!(root.join(&GoStr::from("")).as_str(), Some("/tmp/out"));
    }
}
