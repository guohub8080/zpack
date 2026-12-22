//! PDF 引擎：合并 / 提取页 / 旋转 / 统一页面尺寸 / 元信息。
//!
//! lopdf 负责 PDF 的读取、写出与对象模型；页码规格、纸型表、页面几何（best-fit 缩放）、合并、
//! 目的地的改写都是这里写的（lopdf 没有这些）。对应 Go 侧的 `pdf/` 包（pdfcpu 的封装）：
//! 成功输出的 JSON 键序逐字段对齐，有意的行为差异记在 SPEC §3.5 与差分用例的 skip 理由里。
//!
//! 这里不碰 stdout、不退出进程：错误经 [`EngineError`] 返回，过程提示经 `logf` 回调注入。
//!
//! 产物一律先写临时文件、成功再改名覆盖（[`write`]）：失败不留半成品，也不碰输出路径上原有的文件。
//! 加密文档带 `--password` 读得进来，产物不加密，过程日志里提一句（Go 侧读不了要密码的 PDF）。

mod accessor;
pub mod dests;
pub mod extras;
pub mod merge;
pub mod pages;
pub mod papersize;
pub mod resize;
pub mod spec;
#[cfg(test)]
pub(crate) mod testutil;
mod tree;
pub mod write;

use lopdf::{Document, Object, ObjectId};

use accessor::reference_of;

use crate::archive::EngineError;
use crate::contract::json::Json;

use pages::PageInfo;

/// pt → mm（25.4 ÷ 72 的**正确舍入**双精度值——运行时去算 `25.4 / 72.0` 会差一个 ulp，
/// 输出的末位数字跟着变；Go 的无类型常量也是这么算的）
const POINTS_TO_MM: f64 = 0.3527777777777778;

/// 顺时针 90°（rotate-right）在 /Rotate 里的写法
const ROTATE_RIGHT_DEGREES: i64 = 90;
/// 逆时针 90°（rotate-left）：/Rotate 只记顺时针角，所以是 270°
const ROTATE_LEFT_DEGREES: i64 = 270;
/// rotate-180
const ROTATE_180_DEGREES: i64 = 180;

/// 过程提示的出口
pub type Logf<'a> = &'a dyn Fn(String);

// ── 读取 ──

/// 读入 PDF。空密码 = 不带密码去读（只设了属主密码的文档打得开）；带了密码解不开就报密码错
pub fn load(input: &str, password: &str) -> Result<Document, EngineError> {
    // lopdf 对空文件报的是「文件头不对」——说清楚是空文件
    if std::fs::metadata(input).is_ok_and(|metadata| metadata.len() == 0) {
        return Err(EngineError::Message("PDF 文件是空的（0 字节）".to_string()));
    }
    let load_result = if password.is_empty() {
        Document::load(input)
    } else {
        Document::load_with_password(input, password)
    };
    match load_result {
        // 带密码却读不进去时 lopdf 不报错：文档「读出来了」，只是一页都解不开——统一成需要密码
        Ok(document) if document.is_encrypted() => Err(EngineError::Message(
            "PDF 已加密，需要密码（--password 值）".to_string(),
        )),
        Ok(document) => Ok(document),
        Err(read_err) => Err(read_failure(input, &read_err)),
    }
}

/// 读入一个要改写的文档：源文件带密码保护时提一句——产物是解开的
/// （lopdf 解密后拿掉了 `/Encrypt`；要保留密码保护的写法暂不支持，先说清楚）
pub(super) fn load_to_rewrite(
    input: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<Document, EngineError> {
    let document = load(input, password)?;
    if document.was_encrypted() {
        logf(format!("源文件带密码保护，产物不加密: {input}"));
    }
    Ok(document)
}

/// lopdf 的读错误 → 对外文案：中文要点，库里的英文细节留在括号里备查
fn read_failure(input: &str, read_err: &lopdf::Error) -> EngineError {
    use lopdf::Error as LopdfError;
    use lopdf::ParseError;
    match read_err {
        LopdfError::IO(io_err) => EngineError::Message(format!(
            "无法读取 PDF: {}",
            crate::contract::gopath::go_path_error("open", input, io_err)
        )),
        LopdfError::Parse(ParseError::InvalidFileHeader) => EngineError::Message(
            "不是 PDF 文件：文件头不是 %PDF（扩展名不对，或文件已损坏）".to_string(),
        ),
        LopdfError::InvalidPassword => EngineError::Message("PDF 密码错误".to_string()),
        LopdfError::Decryption(_) | LopdfError::UnsupportedSecurityHandler(_) => {
            EngineError::Message(format!("PDF 的加密解不开（{read_err}）"))
        }
        LopdfError::Decompress(_) => {
            EngineError::Message(format!("PDF 里的数据流解不开（{read_err}）"))
        }
        LopdfError::ReferenceLimit | LopdfError::RecursionLimit => {
            EngineError::Message("PDF 的结构有环或嵌套过深，读不下去（文件损坏）".to_string())
        }
        other => EngineError::Message(format!("无法读取 PDF：文件损坏或结构不支持（{other}）")),
    }
}

/// 页面的有效属性（含沿页树继承的）；页树读不出来时报错
pub(super) fn page_infos(document: &Document) -> Result<Vec<PageInfo>, EngineError> {
    pages::page_infos(document).map_err(EngineError::Message)
}

/// 选中的页都完整吗：页面字典在、内容流对象都在。文件被截断时 lopdf 会扫描重建，
/// 缺的对象静默变成空白页——要产出新文件之前点名报出来（只操作完好的页可以绕开）
pub(super) fn ensure_pages_complete(
    document: &Document,
    infos: &[PageInfo],
    selected: &[i64],
) -> Result<(), EngineError> {
    for page_number in selected {
        let info = &infos[(*page_number - 1) as usize];
        if page_is_incomplete(document, info.id) {
            return Err(EngineError::Message(format!(
                "PDF 不完整：第 {page_number} 页的内容读不出来（文件可能被截断）"
            )));
        }
    }
    Ok(())
}

/// 页面字典读不出来，或内容流引用的对象缺失 / 不是数据流
pub(super) fn page_is_incomplete(document: &Document, page_id: ObjectId) -> bool {
    let Ok(page_dict) = document.get_dictionary(page_id) else {
        return true;
    };
    let Ok(contents) = page_dict.get(b"Contents") else {
        // 没有内容流 = 空白页，合法
        return false;
    };
    let contents = match pages::resolve(document, contents) {
        Some(contents) => contents,
        None => return true,
    };
    let stream_ids: Vec<ObjectId> = match contents {
        Object::Stream(_) => Vec::new(),
        Object::Array(items) => items.iter().filter_map(reference_of).collect(),
        _ => return true,
    };
    stream_ids
        .iter()
        .any(|stream_id| !matches!(document.objects.get(stream_id), Some(Object::Stream(_))))
}

/// 页码规格 → 页码列表。空规格 = 全部页
fn resolve_pages(
    pages_spec: &str,
    page_count: usize,
    logf: Logf<'_>,
) -> Result<Vec<i64>, EngineError> {
    if pages_spec.trim().is_empty() {
        return Ok((1..=page_count as i64).collect());
    }
    let (selected, notices) = spec::parse_pages_spec(pages_spec, page_count as i64)?;
    for notice in notices {
        logf(notice);
    }
    Ok(selected)
}

pub(super) fn file_size(path: &str) -> i64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
        .min(i64::MAX as u64) as i64
}

// ── info ──

/// 一页的明细（`--all-pages`）
#[derive(Debug, Clone)]
pub struct PageItem {
    pub page: usize,
    pub width_pt: f64,
    pub height_pt: f64,
    /// 有效旋转角（含继承的）；0 不出现
    pub rotation: i64,
    /// 这一页声明了字体（文档页）；false 不出现
    pub text: bool,
    /// 非文字页检出的主光栅图像素尺寸（观看态宽高）；文字页或无光栅图时为 `None`（不出现）
    pub image_px: Option<(u32, u32)>,
}

impl PageItem {
    fn of(document: &Document, page_number: usize, info: &PageInfo) -> Self {
        let (width_pt, height_pt) = info.viewing_size();
        let text = pages::page_has_font(document, &info.dict);
        let image_px = if text {
            None
        } else {
            pages::page_primary_image_pixels(document, info)
        };
        Self {
            page: page_number,
            width_pt,
            height_pt,
            rotation: info.rotate,
            text,
            image_px,
        }
    }

    fn to_json(&self) -> Json {
        let mut fields = vec![
            ("page", Json::Int(self.page as i64)),
            ("width_pt", Json::Float(self.width_pt)),
            ("height_pt", Json::Float(self.height_pt)),
        ];
        if self.rotation != 0 {
            fields.push(("rotation", Json::Int(self.rotation)));
        }
        if self.text {
            fields.push(("text", Json::Bool(true)));
        } else if let Some((width_px, height_px)) = self.image_px {
            fields.push(("width_px", Json::Int(i64::from(width_px))));
            fields.push(("height_px", Json::Int(i64::from(height_px))));
        }
        Json::object(fields)
    }
}

/// 元信息（信封 data 载荷）
#[derive(Debug, Clone)]
pub struct InfoReport {
    pub input: String,
    pub page_count: usize,
    /// 首页观看态尺寸（已反映 /Rotate；报的是裁剪框——阅读器实际显示的那个框）
    pub width_pt: f64,
    pub height_pt: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub size_bytes: i64,
    /// 首页有效旋转角；0 不出现
    pub rotation: i64,
    /// 文档型：有页面声明字体（resize 之前体检用）；false 不出现
    pub text_based: bool,
}

impl InfoReport {
    /// `data` 载荷；`all_pages` 给出时附全页明细（`--all-pages`）
    pub fn to_json(&self, all_pages: Option<&[PageItem]>) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.input.clone())),
            ("page_count", Json::Int(self.page_count as i64)),
            ("width_pt", Json::Float(self.width_pt)),
            ("height_pt", Json::Float(self.height_pt)),
            ("width_mm", Json::Float(self.width_mm)),
            ("height_mm", Json::Float(self.height_mm)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ];
        if self.rotation != 0 {
            fields.push(("rotation", Json::Int(self.rotation)));
        }
        if self.text_based {
            fields.push(("text_based", Json::Bool(true)));
        }
        if let Some(all_pages) = all_pages {
            fields.push((
                "pages",
                Json::Array(all_pages.iter().map(PageItem::to_json).collect()),
            ));
        }
        Json::object(fields)
    }
}

/// 体检：元信息 + 逐页明细（一次读盘）。有页读不出内容时在过程日志里点名（文件可能被截断）
pub fn inspect(
    input: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<(InfoReport, Vec<PageItem>), EngineError> {
    let document = load(input, password)?;
    let infos = page_infos(&document)?;
    let unreadable: Vec<i64> = infos
        .iter()
        .enumerate()
        .filter(|(_, info)| page_is_incomplete(&document, info.id))
        .map(|(page_idx, _)| page_idx as i64 + 1)
        .collect();
    if !unreadable.is_empty() {
        logf(format!(
            "第 {} 页的内容读不出来（文件可能被截断）",
            spec::format_page_list(&unreadable)
        ));
    }
    let Some(first) = infos.first() else {
        return Err(EngineError::Message("PDF 里没有页面".to_string()));
    };
    let (width_pt, height_pt) = first.viewing_size();
    let all_pages: Vec<PageItem> = infos
        .iter()
        .enumerate()
        .map(|(page_idx, info)| PageItem::of(&document, page_idx + 1, info))
        .collect();
    let report = InfoReport {
        input: input.to_string(),
        page_count: infos.len(),
        width_pt,
        height_pt,
        width_mm: width_pt * POINTS_TO_MM,
        height_mm: height_pt * POINTS_TO_MM,
        size_bytes: file_size(input),
        rotation: first.rotate,
        text_based: all_pages.iter().any(|page| page.text),
    };
    Ok((report, all_pages))
}

// ── extract ──

/// 提取页的结果（信封 data 载荷）
#[derive(Debug, Clone)]
pub struct ExtractReport {
    pub input: String,
    pub output: String,
    pub pages_spec: String,
    /// 实际提取的页码（升序去重）
    pub pages: Vec<i64>,
    pub source_page_count: usize,
    pub size_bytes: i64,
}

impl ExtractReport {
    /// `data` 载荷
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("pages_spec", Json::str(self.pages_spec.clone())),
            (
                "pages",
                Json::Array(self.pages.iter().map(|page| Json::Int(*page)).collect()),
            ),
            (
                "source_page_count",
                Json::Int(self.source_page_count as i64),
            ),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 提取的收尾数据：结果 + 摘掉的链接数（给调用方记日志）
#[derive(Debug, Clone)]
pub struct ExtractOutcome {
    pub report: ExtractReport,
    /// 目标页没被提取、从页面上摘掉的链接注释数
    pub removed_links: usize,
}

/// 提取指定页到新 PDF。页码 1 起、区间闭区间、开尾 `8-` 到末页；升序去重
pub fn extract(
    input: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<ExtractOutcome, EngineError> {
    let mut document = load_to_rewrite(input, password, logf)?;
    let infos = page_infos(&document)?;
    let (selected, notices) = spec::parse_pages_spec(pages_spec, infos.len() as i64)?;
    for notice in notices {
        logf(notice);
    }
    ensure_pages_complete(&document, &infos, &selected)?;
    let kept: Vec<PageInfo> = selected
        .iter()
        .map(|page| infos[(*page - 1) as usize].clone())
        .collect();
    tree::flatten_page_tree(&mut document, &kept)?;
    let kept_ids: Vec<ObjectId> = kept.iter().map(|info| info.id).collect();
    let removed_links = dests::prune_after_extract(&mut document, &kept_ids)?;
    document.prune_objects();
    write::save_document(&mut document, output)?;
    Ok(ExtractOutcome {
        report: ExtractReport {
            input: input.to_string(),
            output: output.to_string(),
            pages_spec: pages_spec.to_string(),
            pages: selected,
            source_page_count: infos.len(),
            size_bytes: file_size(output),
        },
        removed_links,
    })
}

/// 按给定顺序重排页面（可同时删去未列出的页）：严格保留 `pages_spec` 中的先后顺序，不升序重排，
/// 同步保留仍存活页面的书签与链接并裁剪失效目标。
pub fn reorder(
    input: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<ExtractOutcome, EngineError> {
    let mut document = load_to_rewrite(input, password, logf)?;
    let infos = page_infos(&document)?;
    let ordered = spec::parse_ordered_pages_spec(pages_spec, infos.len() as i64)
        .map_err(EngineError::Message)?;
    ensure_pages_complete(&document, &infos, &ordered)?;
    let kept: Vec<PageInfo> = ordered
        .iter()
        .map(|page| infos[(*page - 1) as usize].clone())
        .collect();
    tree::flatten_page_tree(&mut document, &kept)?;
    let kept_ids: Vec<ObjectId> = kept.iter().map(|info| info.id).collect();
    let removed_links = dests::prune_after_extract(&mut document, &kept_ids)?;
    document.prune_objects();
    write::save_document(&mut document, output)?;
    Ok(ExtractOutcome {
        report: ExtractReport {
            input: input.to_string(),
            output: output.to_string(),
            pages_spec: pages_spec.to_string(),
            pages: ordered,
            source_page_count: infos.len(),
            size_bytes: file_size(output),
        },
        removed_links,
    })
}

// ── rotate ──

/// 旋转的结果（信封 data 载荷）
#[derive(Debug, Clone)]
pub struct RotateReport {
    pub input: String,
    pub output: String,
    /// left / right / 180
    pub direction: String,
    /// 空规格 = 全部页（不出现在 JSON 里）
    pub pages_spec: String,
    /// 实际旋转的页码（升序）
    pub pages: Vec<i64>,
    pub page_count: usize,
    pub total_pages: usize,
    pub size_bytes: i64,
}

impl RotateReport {
    /// `data` 载荷
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("direction", Json::str(self.direction.clone())),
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

/// 语义方向 → /Rotate 里累加的顺时针角
pub fn rotate_degrees(direction: &str) -> Result<i64, EngineError> {
    match direction {
        "right" => Ok(ROTATE_RIGHT_DEGREES),
        "left" => Ok(ROTATE_LEFT_DEGREES),
        "180" => Ok(ROTATE_180_DEGREES),
        other => Err(EngineError::Message(format!(
            "方向需 left/right/180，收到: {other}"
        ))),
    }
}

/// 旋转指定页：改页面字典的 `/Rotate`（元数据级零损——内容字节不动，阅读器按属性转）。
/// 已转过的页再转是累加；转满 360° 在页面上明写 0。`pages_spec` 空 = 全部页
pub fn rotate(
    input: &str,
    direction: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<RotateReport, EngineError> {
    let degrees = rotate_degrees(direction)?;
    let mut document = load_to_rewrite(input, password, logf)?;
    let infos = page_infos(&document)?;
    let selected = resolve_pages(pages_spec, infos.len(), logf)?;
    ensure_pages_complete(&document, &infos, &selected)?;
    for page_number in &selected {
        let info = &infos[(*page_number - 1) as usize];
        let effective = (info.rotate + degrees) % 360;
        let page_dict = document
            .get_dictionary_mut(info.id)
            .map_err(|_| EngineError::Message(format!("第 {page_number} 页的页面字典读不出来")))?;
        if effective == 0 {
            // 转满一圈要明写 0，不能把 /Rotate 去掉：角度是从上层的页树节点继承来的时候，
            // 去掉等于回到继承值，页面照旧转着（90° 的页逆时针转一回，观看态应当变回来）
            page_dict.set("Rotate", Object::Integer(0));
        } else {
            page_dict.set("Rotate", Object::Integer(effective));
        }
    }
    write::save_document(&mut document, output)?;
    Ok(RotateReport {
        input: input.to_string(),
        output: output.to_string(),
        direction: direction.to_string(),
        pages_spec: pages_spec.to_string(),
        page_count: selected.len(),
        pages: selected,
        total_pages: infos.len(),
        size_bytes: file_size(output),
    })
}

/// 观看态左右镜像指定页：不重编码原内容流，仅包裹 CTM 水平镜像矩阵并同步变换标注矩形。
/// 原页带有 `/Rotate` 时一并折算进观看态并清零 `/Rotate`，保证镜像沿屏幕竖轴生效。`pages_spec` 空 = 全部页
pub fn mirror(
    input: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<RotateReport, EngineError> {
    let mut document = load_to_rewrite(input, password, logf)?;
    let infos = page_infos(&document)?;
    let selected = resolve_pages(pages_spec, infos.len(), logf)?;
    ensure_pages_complete(&document, &infos, &selected)?;
    for page_number in &selected {
        resize::mirror_page(
            &mut document,
            &infos[(*page_number - 1) as usize],
            *page_number,
        )?;
    }
    write::save_document(&mut document, output)?;
    Ok(RotateReport {
        input: input.to_string(),
        output: output.to_string(),
        direction: "mirror".to_string(),
        pages_spec: pages_spec.to_string(),
        page_count: selected.len(),
        pages: selected,
        total_pages: infos.len(),
        size_bytes: file_size(output),
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::testutil::{
        encrypted_doc, load as load_bytes, scratch_dir, serialize, temp_path, write_fixture,
    };
    use super::*;

    /// 两页：第 1 页自己带 /Rotate 90；第 2 页的 90 写在它上层的中间节点上
    fn inherited_rotation_fixture(dir: &std::path::Path) -> String {
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate 90 /Resources << >> /Contents 6 0 R >>",
            "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R] /Count 1 /Rotate 90 /Resources << >> >>",
            "<< /Type /Page /Parent 4 0 R /MediaBox [0 0 300 400] /Contents 6 0 R >>",
            "<< /Length 5 >>\nstream\n0 0 m\nendstream",
        ];
        write_fixture(dir, "turned.pdf", &serialize(&bodies))
    }

    /// 90° 的页逆时针转回 0：角度是自己写的、还是继承来的，观看态都要变回来
    #[test]
    fn rotate_back_to_zero_overrides_inherited_rotation() {
        let dir = scratch_dir("rotate");
        let source = inherited_rotation_fixture(&dir);
        let output = temp_path(&dir, "back.pdf");
        rotate(&source, "left", "", &output, "", &|_| {}).expect("旋转");
        let document = load_bytes(&std::fs::read(&output).expect("产物"));
        let infos = page_infos(&document).expect("页面");
        assert_eq!(infos[0].rotate, 0);
        assert_eq!(infos[1].rotate, 0, "继承来的 90 被页面上的 0 盖住");
        assert_eq!(infos[1].dict.get(b"Rotate").ok(), Some(&Object::Integer(0)));
        // 300×400 的页转着的时候观看态是横的；转回来是竖的
        assert_eq!(infos[1].viewing_size(), (300.0, 400.0));
        std::fs::remove_dir_all(dir).ok();
    }

    /// 产物里没有加密字典了
    fn decrypted_bytes(path: &str) -> Vec<u8> {
        let saved = std::fs::read(path).expect("产物");
        assert!(
            !saved.windows(8).any(|window| window == b"/Encrypt"),
            "产物不该再加密"
        );
        saved
    }

    /// 加密文档：不带密码、密码错都读不进来；带对密码读得进来，产物解开了、日志里提一句
    #[test]
    fn encrypted_documents_need_the_password_and_come_out_decrypted() {
        let dir = scratch_dir("encrypted");
        let secret = write_fixture(&dir, "secret.pdf", &encrypted_doc("owner", "secret"));
        let logs = RefCell::new(Vec::new());
        let logf = |message: String| logs.borrow_mut().push(message);

        for (password, expected) in [("", "需要密码"), ("wrong", "密码错误")] {
            let error = load(&secret, password).expect_err("读不进来");
            let EngineError::Message(text) = &error else {
                panic!("应当是文案错误: {error:?}")
            };
            assert!(text.contains(expected), "{text}");
        }
        let output = temp_path(&dir, "extracted.pdf");
        extract(&secret, "1", &output, "secret", &logf).expect("带对密码提取得出来");
        decrypted_bytes(&output);
        assert_eq!(
            logs.borrow().as_slice(),
            [format!("源文件带密码保护，产物不加密: {secret}")]
        );

        // 只设属主密码的：空口令打得开，同样提一句（权限限制跟着没了）
        logs.borrow_mut().clear();
        let open = write_fixture(&dir, "open.pdf", &encrypted_doc("owner", ""));
        let output = temp_path(&dir, "rotated.pdf");
        rotate(&open, "right", "", &output, "", &logf).expect("空口令转得了");
        decrypted_bytes(&output);
        assert_eq!(
            logs.borrow().as_slice(),
            [format!("源文件带密码保护，产物不加密: {open}")]
        );

        // 合并：只点名带密码的那一份；不带密码的文档不提
        logs.borrow_mut().clear();
        let plain = write_fixture(
            &dir,
            "plain.pdf",
            &serialize(&[
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>",
            ]),
        );
        let output = temp_path(&dir, "merged.pdf");
        merge::merge(&[plain.clone(), secret.clone()], &output, "secret", &logf).expect("合并");
        decrypted_bytes(&output);
        assert_eq!(
            logs.borrow().as_slice(),
            [format!("源文件带密码保护，产物不加密: {secret}")]
        );
        let output = temp_path(&dir, "plain-merged.pdf");
        merge::merge(&[plain.clone(), plain], &output, "", &logf).expect("合并");
        assert_eq!(logs.borrow().len(), 1, "不带密码的文档不提");
        std::fs::remove_dir_all(dir).ok();
    }

    /// 左右镜像：不改变观看态尺寸、写入水平翻转矩阵、折叠继承旋转并同步镜像标注矩形
    #[test]
    fn mirror_flips_viewing_content_folds_rotation_and_moves_annotations() {
        let dir = scratch_dir("mirror");
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 5 0 R /Annots [6 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate 90 /Contents 5 0 R >>",
            "<< /Length 5 >>\nstream\n0 0 m\nendstream",
            "<< /Type /Annot /Subtype /Link /Rect [20 50 100 120] >>",
        ];
        let source = write_fixture(&dir, "two.pdf", &serialize(&bodies));
        let output = temp_path(&dir, "mirrored.pdf");
        let report = mirror(&source, "", &output, "", &|_| {}).expect("左右镜像");
        assert_eq!(report.direction, "mirror");
        assert_eq!(report.pages, vec![1, 2]);

        let document = load_bytes(&std::fs::read(&output).expect("产物"));
        let infos = page_infos(&document).expect("页面");
        // 第 1 页：原 300×400，镜像后仍 300×400，且内容流前垫 -1 0 0 1 300 0 cm
        assert_eq!(infos[0].viewing_size(), (300.0, 400.0));
        assert_eq!(infos[0].rotate, 0);
        let first_content =
            String::from_utf8_lossy(&document.get_page_content(infos[0].id)).into_owned();
        assert!(
            first_content.contains("-1 0 0 1 300 0 cm"),
            "第 1 页缺少水平镜像矩阵: {first_content}"
        );
        // 标注 [20 50 100 120] 沿 x=150 镜像后落在 [200 50 280 120]
        let (_, annotations) =
            dests::page_annotations(&document, infos[0].id).expect("第 1 页标注");
        let annot_dict = match &annotations[0] {
            Object::Reference(annot_id) => document.get_dictionary(*annot_id).expect("标注字典"),
            Object::Dictionary(dict) => dict,
            other => panic!("意外标注对象: {other:?}"),
        };
        let moved_rect =
            pages::rect_of(&document, annot_dict.get(b"Rect").expect("Rect")).expect("矩形");
        assert!((moved_rect.left - 200.0).abs() < 1e-6);
        assert!((moved_rect.bottom - 50.0).abs() < 1e-6);
        assert!((moved_rect.right - 280.0).abs() < 1e-6);
        assert!((moved_rect.top - 120.0).abs() < 1e-6);

        // 第 2 页：原 /Rotate 90（观看态 400×300），镜像后保持 400×300 且 /Rotate 归零
        assert_eq!(infos[1].viewing_size(), (400.0, 300.0));
        assert_eq!(infos[1].rotate, 0);
        let second_content =
            String::from_utf8_lossy(&document.get_page_content(infos[1].id)).into_owned();
        assert!(
            second_content.contains("-1 0 0 1 400 0 cm"),
            "第 2 页缺少按观看态宽 400 的镜像矩阵: {second_content}"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    /// 重排页序（含同时删页）：各页尺寸严格按指定顺序落盘，不被升序重排
    #[test]
    fn reorder_preserves_custom_page_order_and_drops_omitted_pages() {
        let dir = scratch_dir("reorder");
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 6 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 6 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 6 0 R >>",
            "<< /Length 5 >>\nstream\n0 0 m\nendstream",
        ];
        let source = write_fixture(&dir, "three.pdf", &serialize(&bodies));
        let output = temp_path(&dir, "reordered.pdf");
        let outcome = reorder(&source, "3,1", &output, "", &|_| {}).expect("重排");
        assert_eq!(outcome.report.pages, vec![3, 1]);
        assert_eq!(outcome.report.source_page_count, 3);

        let document = load_bytes(&std::fs::read(&output).expect("产物"));
        let infos = page_infos(&document).expect("页面");
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0].viewing_size(), (300.0, 400.0));
        assert_eq!(infos[1].viewing_size(), (100.0, 200.0));
        std::fs::remove_dir_all(dir).ok();
    }
}
