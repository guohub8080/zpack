//! 内置引擎：`office_oxide` 打开旧格式文档、经它的中间表示写成 OOXML。
//!
//! MS 扩展名走路径级打开（库按魔数认容器）；WPS 别名不是库认的扩展名，先看 OLE2 魔数、再按对应的
//! MS 格式从文件读。族匹配在这里按内容再核一遍——库打开 `.doc` 失败时会问容器里到底是哪一种文档、
//! 换过来接着读，所以 `sheet.xls` 改名成 `.doc` 也能打开，转出来却是一个装着表格的 docx。
//!
//! 产物先写同目录的临时文件、成功才改名顶上去（[`StagedOutput`]）。

use office_oxide::{Document, DocumentFormat, OfficeError};

use super::content::{check_magic, read_failure};
use super::staged::StagedOutput;
use super::{Family, Found, Install, Log, Probe, Request};

/// 文档要密码才打得开
const PASSWORD_PROTECTED: &str = "文档带密码保护——请先在 Office / WPS 里去掉密码再转换";

/// 内置引擎恒有一份、恒能用：版本号就是库的版本
pub(super) fn detect(_probe: &Probe<'_>) -> Found {
    let mut install = Install::new("内置引擎", String::new(), Vec::new());
    install.version = office_oxide::VERSION.to_string();
    Found::one(install)
}

/// 内置引擎（[`super::ConvertFn`]）：不看点名的是哪一份——只有一份
pub(super) fn convert(
    _install: &Install,
    input: &str,
    output: &str,
    request: &Request,
    log: Log<'_>,
) -> Result<(), String> {
    if request.output_extension == ".pdf" {
        return Err("内置引擎不支持导出 PDF——将尝试本机 Microsoft Office / WPS / LibreOffice".to_string());
    }
    check_magic(input, request)?;
    let document = open_document(input, request)?;
    // 族匹配按内容再核一遍：容器里装的得是扩展名说的那一种文档
    if let Some(actual) = actual_family(document.format())
        && actual != request.family
    {
        return Err(format!(
            "内容与扩展名不符：{input} 里装的是 {}，不是 {}——把扩展名改对再转",
            actual.label(),
            request.family.label()
        ));
    }
    // 读得不完整的地方如实告诉用户（产物照常转出——读出来的部分都在）
    for damage in document.damage() {
        log(format!("文档读得不完整，转换结果可能缺内容：{damage}"));
    }
    let staged = StagedOutput::new(output);
    document
        .save_as(staged.temp_path())
        .map_err(|err| format!("转换失败（office_oxide：{err}）——文件可能损坏或含不支持的特性"))?;
    staged.commit()
}

/// 打开文档，失败换成对外的文案
fn open_document(input: &str, request: &Request) -> Result<Document, String> {
    let result = if request.alias {
        open_alias(input, request.family)?
    } else {
        Document::open(input)
    };
    result.map_err(|err| open_failure(err, request))
}

/// WPS 别名不是库认的扩展名：按对应的 MS 格式从文件读
fn open_alias(input: &str, family: Family) -> Result<Result<Document, OfficeError>, String> {
    let file = std::fs::File::open(input).map_err(|open_err| read_failure(&open_err))?;
    Ok(Document::from_reader(file, legacy_format(family)))
}

/// 三个族在 office_oxide 里的旧格式
fn legacy_format(family: Family) -> DocumentFormat {
    match family {
        Family::Word => DocumentFormat::Doc,
        Family::Sheet => DocumentFormat::Xls,
        Family::Show => DocumentFormat::Ppt,
    }
}

/// 库实际读出来的格式属于哪一族
fn actual_family(format: DocumentFormat) -> Option<Family> {
    match format {
        DocumentFormat::Docx | DocumentFormat::Doc => Some(Family::Word),
        DocumentFormat::Xlsx | DocumentFormat::Xls => Some(Family::Sheet),
        DocumentFormat::Pptx | DocumentFormat::Ppt => Some(Family::Show),
    }
}

/// 打不开的原因 → 对外的文案
fn open_failure(err: OfficeError, request: &Request) -> String {
    let detail = err.to_string();
    if detail.to_lowercase().contains("encrypt") || detail.contains("password") {
        return PASSWORD_PROTECTED.to_string();
    }
    let core_format = request.family.core_format();
    if request.alias {
        format!("WPS 文件按 {core_format} 解析失败——可能是 WPS 私有格式（用 WPS Office 另存）")
    } else {
        format!(
            "无法读取 {}——文件损坏或非 {core_format} 二进制格式",
            request.input_extension
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 库的六种格式各归各的族
    #[test]
    fn formats_map_to_families() {
        assert_eq!(actual_family(DocumentFormat::Doc), Some(Family::Word));
        assert_eq!(actual_family(DocumentFormat::Docx), Some(Family::Word));
        assert_eq!(actual_family(DocumentFormat::Xls), Some(Family::Sheet));
        assert_eq!(actual_family(DocumentFormat::Xlsx), Some(Family::Sheet));
        assert_eq!(actual_family(DocumentFormat::Ppt), Some(Family::Show));
        assert_eq!(actual_family(DocumentFormat::Pptx), Some(Family::Show));
        assert_eq!(legacy_format(Family::Word), DocumentFormat::Doc);
        assert_eq!(legacy_format(Family::Sheet), DocumentFormat::Xls);
        assert_eq!(legacy_format(Family::Show), DocumentFormat::Ppt);
    }

    /// 打不开的文案：加密的单独说，其余按是不是 WPS 别名分
    #[test]
    fn open_failures_are_worded() {
        let mut request = super::super::Request {
            family: Family::Word,
            alias: false,
            input_extension: ".doc".to_string(),
            output_extension: ".docx".to_string(),
        };
        let encrypted = OfficeError::UnsupportedFormat(
            "the file is a password-protected (encrypted) OOXML package".to_string(),
        );
        assert_eq!(open_failure(encrypted, &request), PASSWORD_PROTECTED);

        let damaged = || OfficeError::UnsupportedFormat("not a compound file".to_string());
        assert_eq!(
            open_failure(damaged(), &request),
            "无法读取 .doc——文件损坏或非 doc 二进制格式"
        );
        request.alias = true;
        request.input_extension = ".wps".to_string();
        assert_eq!(
            open_failure(damaged(), &request),
            "WPS 文件按 doc 解析失败——可能是 WPS 私有格式（用 WPS Office 另存）"
        );
    }

    /// 只有 OLE2 魔数、里面什么都没有：过得了门槛，库报它自己的错
    #[test]
    fn empty_container_fails_at_the_library() {
        let base = std::env::temp_dir().join(format!("zpack-office-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("建临时目录");
        let private = base.join("old.wps");
        std::fs::write(&private, [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
            .expect("只有魔数");
        assert!(
            open_alias(&private.to_string_lossy(), Family::Word)
                .expect("读得了文件")
                .is_err(),
            "空容器打不开"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
