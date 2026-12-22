//! 四个引擎共用的门槛：内容得像个 Office 文档。
//!
//! OLE2 复合文档是 doc / xls / ppt 与现代 WPS 文件共用的容器；MS 扩展名另外认 OOXML 包（zip——改了
//! 扩展名的 docx / xlsx / pptx，内置引擎按魔数自己会认）。每个引擎函数开头各调一次——引擎各自独立、
//! 单独拿去组合也不漏这一道。外部套件不挡的话，LibreOffice 会把一个垃圾文件当纯文本「转」出一个
//! 报成功的文档。

use std::io::Read;

use super::Request;

/// OLE2 复合文档魔数
const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// zip 包魔数（OOXML / ODF 文档就是个 zip 包）
const PACKAGE_MAGIC: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];

/// RTF 文档魔数
const RTF_MAGIC: [u8; 5] = *b"{\\rtf";

/// WPS 别名文件的魔数不对
const NOT_MODERN_WPS: &str =
    "非现代 WPS 文件（WPS 私有二进制不支持——请用 WPS Office 另存为对应 MS 格式）";

/// 内容得像个 Office 容器才放行；过不了返回的文案就是对外的 error_info
pub(super) fn check_magic(input: &str, request: &Request) -> Result<(), String> {
    let mut file = std::fs::File::open(input).map_err(|open_err| read_failure(&open_err))?;
    let mut magic = [0u8; 8];
    let read_len = file
        .read(&mut magic)
        .map_err(|read_err| read_failure(&read_err))?;
    let is_ole2 = read_len == magic.len() && magic == OLE2_MAGIC;
    let is_package = !request.alias && read_len >= 4 && magic[..4] == PACKAGE_MAGIC;
    let is_rtf = request.input_extension == ".rtf" && read_len >= 5 && magic[..5] == RTF_MAGIC;
    if is_ole2 || is_package || is_rtf {
        return Ok(());
    }
    if request.alias {
        Err(NOT_MODERN_WPS.to_string())
    } else {
        Err(format!(
            "无法读取 {}——文件损坏或非 {} 二进制格式",
            request.input_extension,
            request.family.core_format()
        ))
    }
}

/// 读文件失败的文案
pub(super) fn read_failure(read_err: &std::io::Error) -> String {
    format!(
        "读取失败: {}",
        crate::contract::gopath::go_io_error_text(read_err)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::Family;

    /// WPS 别名先看魔数：不是 OLE2 容器的一律是「非现代 WPS 文件」，不到库那一步
    #[test]
    fn alias_needs_the_ole2_magic() {
        let base = std::env::temp_dir().join(format!("zpack-office-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("建临时目录");
        let private = base.join("old.wps");
        let mut request = Request {
            family: Family::Word,
            alias: true,
            input_extension: ".wps".to_string(),
            output_extension: ".docx".to_string(),
        };
        std::fs::write(&private, [0x00, 0x01, 0x02, b'w', b'p', b's']).expect("造样本");
        assert_eq!(
            check_magic(&private.to_string_lossy(), &request),
            Err(NOT_MODERN_WPS.to_string())
        );
        std::fs::write(&private, PACKAGE_MAGIC).expect("zip 包顶着 wps 的名字");
        assert_eq!(
            check_magic(&private.to_string_lossy(), &request),
            Err(NOT_MODERN_WPS.to_string())
        );
        std::fs::write(&private, OLE2_MAGIC).expect("只有魔数");
        assert_eq!(check_magic(&private.to_string_lossy(), &request), Ok(()));

        // MS 扩展名：OLE2 与 zip 包都放行，其余是「无法读取」
        request.alias = false;
        request.input_extension = ".doc".to_string();
        assert_eq!(check_magic(&private.to_string_lossy(), &request), Ok(()));
        std::fs::write(&private, PACKAGE_MAGIC).expect("zip 包顶着 doc 的名字");
        assert_eq!(check_magic(&private.to_string_lossy(), &request), Ok(()));
        std::fs::write(&private, b"garbage").expect("造样本");
        assert_eq!(
            check_magic(&private.to_string_lossy(), &request),
            Err("无法读取 .doc——文件损坏或非 doc 二进制格式".to_string())
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
