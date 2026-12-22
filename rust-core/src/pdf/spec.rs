//! 命令行里的两种规格：页码规格（`--pages 1-3,5,8-`）与页面尺寸规格（`--size a4|a4l|letter|210x297mm|595x842`）。
//!
//! 页码：1 起、闭区间、`8-` 到末页、`-5` 从首页到 5，升序去重。区间的**末端**超出末页按宽尾处理
//! （截至末页并给一句提示——与视频剪辑同一语义）；起始页不存在仍然报错：没有可提取的页。
//!
//! 这里不碰文件：输入是规格原文与总页数，输出是页码列表与过程提示（由调用方决定怎么记日志）。

use std::collections::{BTreeSet, HashSet};

use crate::contract::args;

use super::papersize;

/// 每英寸的点数（PDF 的 1pt = 1/72 英寸）
const POINTS_PER_INCH: f64 = 72.0;
/// 毫米 → 点（72 ÷ 25.4）。换算系数写成**正确舍入**的双精度字面量：运行时拿 `72.0 / 25.4` 去算
/// （先把 25.4 舍入再除）会差一个 ulp，结果的末位数字跟着变。Go 的无类型常量算的也是这个值
const MM_TO_PT: f64 = 2.8346456692913384;
/// 厘米 → 点（720 ÷ 25.4，同上）
const CM_TO_PT: f64 = 28.346456692913385;
/// 人读页码列表最多逐个列出的页数
const PAGE_LIST_CAP: usize = 10;

/// 页面尺寸规格解析的结果（pt）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width_pt: f64,
    pub height_pt: f64,
    /// 纸型名带了方向尾缀（L / P）：强制按这个方向摆，横页的内容转 90° 放进竖页；不带则横页保横
    pub enforce_orientation: bool,
}

/// 页码规格里的一个数：`strconv.Atoi` 的语义——可带正负号的十进制整数
fn parse_number(text: &str) -> Option<i64> {
    args::parse_int_strict(text)
}

/// 单个页码：必须在 1..=page_count 里
fn parse_page_number(text: &str, page_count: i64) -> Option<i64> {
    let number = parse_number(text)?;
    (1..=page_count).contains(&number).then_some(number)
}

/// 解析页码规格。返回（升序去重的页码，钳制提示）
pub fn parse_pages_spec(spec: &str, page_count: i64) -> Result<(Vec<i64>, Vec<String>), String> {
    if spec.trim().is_empty() {
        return Err("--pages 缺少值（如 1-3,5,8-）".to_string());
    }
    let mut selected: BTreeSet<i64> = BTreeSet::new();
    let mut notices = Vec::new();
    for token in spec.split(',') {
        let token = token.trim();
        // 最多切两段：「8-」「-5」「3-7」都靠第一处连字符分出起点与终点
        let (from_text, to_text) = match token.split_once('-') {
            Some((from_text, to_text)) => (from_text, to_text),
            None => (token, ""),
        };
        if !from_text.is_empty() && !to_text.is_empty() {
            let Some(from) = parse_page_number(from_text, page_count) else {
                return Err(format!("起始页非法: {token}（共 {page_count} 页）"));
            };
            let Some(to) = parse_number(to_text).filter(|to| *to >= from) else {
                return Err(format!("页码区间非法: {token}"));
            };
            // 宽尾：末端超出末页截至末页（起始页已经校验过存在）
            let to = if to > page_count {
                notices.push(format!(
                    "页码区间 {token} 超出末页，已截至第 {page_count} 页（末页）"
                ));
                page_count
            } else {
                to
            };
            selected.extend(from..=to);
        } else if !from_text.is_empty() && token.contains('-') {
            // 「8-」= 8 到末页；起始页不存在没有可提取的页，报错
            let Some(from) = parse_page_number(from_text, page_count) else {
                return Err(format!(
                    "页码非法: {token}（共 {page_count} 页）——起始页不存在"
                ));
            };
            selected.extend(from..=page_count);
        } else if !from_text.is_empty() {
            let Some(number) = parse_page_number(from_text, page_count) else {
                return Err(format!("页码非法: {token}（共 {page_count} 页）"));
            };
            selected.insert(number);
        } else if !to_text.is_empty() {
            // 「-5」= 首页到 5
            let Some(to) = parse_number(to_text).filter(|to| *to >= 1) else {
                return Err(format!("页码区间非法: {token}"));
            };
            let to = if to > page_count {
                notices.push(format!(
                    "页码区间 {token} 超出末页，已截至第 {page_count} 页（末页）"
                ));
                page_count
            } else {
                to
            };
            selected.extend(1..=to);
        } else {
            return Err(format!("页码规格非法: {token}"));
        }
    }
    Ok((selected.into_iter().collect(), notices))
}

/// 解析保序页码规格（供 `pdf reorder` 用）：严格保留用户给出的先后顺序，
/// 支持单页与正/逆序闭区间（如 `3,1,2`、`5-3,1`），不允许重复页码或越界。
pub fn parse_ordered_pages_spec(spec: &str, page_count: i64) -> Result<Vec<i64>, String> {
    if spec.trim().is_empty() {
        return Err("--pages 缺少值（如 3,1,2 或 5-3,1）".to_string());
    }
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for raw_token in spec.split(',') {
        let token = raw_token.trim();
        if token.is_empty() {
            return Err(format!("页码规格非法: {spec}"));
        }
        let mut push_page = |number: i64| -> Result<(), String> {
            if !seen.insert(number) {
                return Err(format!("重排页码重复: 第 {number} 页"));
            }
            ordered.push(number);
            Ok(())
        };
        if let Some((from_text, to_text)) = token.split_once('-') {
            if from_text.is_empty() || to_text.is_empty() {
                return Err(format!("重排页码区间需给出起止页: {token}"));
            }
            let Some(from) = parse_page_number(from_text, page_count) else {
                return Err(format!("页码非法: {token}（共 {page_count} 页）"));
            };
            let Some(to) = parse_page_number(to_text, page_count) else {
                return Err(format!("页码非法: {token}（共 {page_count} 页）"));
            };
            if from <= to {
                for number in from..=to {
                    push_page(number)?;
                }
            } else {
                for number in (to..=from).rev() {
                    push_page(number)?;
                }
            }
        } else {
            let Some(number) = parse_page_number(token, page_count) else {
                return Err(format!("页码非法: {token}（共 {page_count} 页）"));
            };
            push_page(number)?;
        }
    }
    Ok(ordered)
}

/// 页码列表的人读形态（「2、5、7」）；超过 10 个截断为「…等 N 页」
pub fn format_page_list(pages: &[i64]) -> String {
    let mut parts = Vec::with_capacity(pages.len().min(PAGE_LIST_CAP + 1));
    for (idx, page) in pages.iter().enumerate() {
        if idx >= PAGE_LIST_CAP {
            parts.push(format!("…等 {} 页", pages.len()));
            break;
        }
        parts.push(page.to_string());
    }
    parts.join("、")
}

/// `strconv.ParseFloat` 的语义：接受科学计数法与小数；无穷大与 NaN 不算合法的尺寸
fn parse_dimension(text: &str) -> Option<f64> {
    let value = text.trim().parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// 解析页面尺寸规格：纸型（可带 L / P 方向尾缀）或自定义 `WxH[mm|cm|in]`（缺省 pt）
pub fn parse_page_size_spec(spec: &str) -> Result<PageSize, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("--size 缺少值（纸型如 a4/letter，或 210x297mm / 595x842）".to_string());
    }
    let upper = trimmed.to_uppercase();
    // 整名先查表：Legal、JuniorLegal 自己以 L 结尾，不能被当成方向尾缀剥掉
    if let Some((width_pt, height_pt)) = papersize::lookup(&upper) {
        return Ok(PageSize {
            width_pt,
            height_pt,
            enforce_orientation: false,
        });
    }
    let forced_orientation = match upper.as_bytes().last() {
        Some(b'L') => Some(true),
        Some(b'P') => Some(false),
        _ => None,
    };
    if let Some(landscape) = forced_orientation {
        // 能走到这里说明名字非空，且最后一个字节是 ASCII：按字符切掉尾缀是安全的
        let paper_name = upper[..upper.len() - 1].trim_end();
        if let Some((paper_width, paper_height)) = papersize::lookup(paper_name) {
            // 纸型缺省的方向与要求的不同时，宽高对调
            let swap = (paper_width > paper_height) != landscape;
            return Ok(PageSize {
                width_pt: if swap { paper_height } else { paper_width },
                height_pt: if swap { paper_width } else { paper_height },
                enforce_orientation: true,
            });
        }
    }
    // 自定义 WxH：单位后缀显式剥离
    let mut number_text = trimmed.to_lowercase();
    let mut unit = "";
    for unit_name in ["mm", "cm", "in"] {
        if let Some(without_unit) = number_text.strip_suffix(unit_name) {
            number_text = without_unit.to_string();
            unit = unit_name;
            break;
        }
    }
    let invalid_shape =
        || format!("--size 需纸型（a4/letter）或 WxH 格式（210x297mm / 595x842），收到: {spec}");
    let Some((width_text, height_text)) = number_text.split_once('x') else {
        return Err(invalid_shape());
    };
    let points_per_unit = match unit {
        "" => 1.0,
        "mm" => MM_TO_PT,
        "cm" => CM_TO_PT,
        "in" => POINTS_PER_INCH,
        // 上面只会剥这三个后缀之一
        _ => unreachable!("单位只可能是 mm / cm / in"),
    };
    let dimension = match (parse_dimension(width_text), parse_dimension(height_text)) {
        (Some(width), Some(height)) if width > 0.0 && height > 0.0 => PageSize {
            width_pt: width * points_per_unit,
            height_pt: height * points_per_unit,
            // 自定义尺寸与不带尾缀的纸型一样：横页保横
            enforce_orientation: false,
        },
        _ => {
            return Err(format!(
                "--size 宽高需正数（210x297mm / 595x842），收到: {spec}"
            ));
        }
    };
    Ok(dimension)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(spec: &str, page_count: i64) -> Vec<i64> {
        parse_pages_spec(spec, page_count)
            .unwrap_or_else(|error_text| panic!("{spec}: {error_text}"))
            .0
    }

    fn notices(spec: &str, page_count: i64) -> Vec<String> {
        parse_pages_spec(spec, page_count).expect("规格合法").1
    }

    fn error(spec: &str, page_count: i64) -> String {
        parse_pages_spec(spec, page_count).expect_err("规格应当非法")
    }

    #[test]
    fn pages_spec_shapes() {
        assert_eq!(pages("1-3", 5), vec![1, 2, 3]);
        assert_eq!(pages("5", 5), vec![5]);
        assert_eq!(pages("4-", 5), vec![4, 5]);
        assert_eq!(pages("-2", 5), vec![1, 2]);
        assert_eq!(pages("1,3,5", 5), vec![1, 3, 5]);
        // 乱序、重复、带空白：升序去重
        assert_eq!(pages(" 5 , 1-2 ,2, 4 ", 5), vec![1, 2, 4, 5]);
        // 宽尾：末端超出截至末页并提示
        assert_eq!(pages("4-10", 5), vec![4, 5]);
        assert_eq!(pages("3-5", 5), vec![3, 4, 5]);
        assert_eq!(pages("7-9", 9), vec![7, 8, 9]);
        assert_eq!(pages("-99", 3), vec![1, 2, 3]);
        assert_eq!(
            notices("4-10", 5),
            vec!["页码区间 4-10 超出末页，已截至第 5 页（末页）"]
        );
        assert_eq!(
            notices("-99", 3),
            vec!["页码区间 -99 超出末页，已截至第 3 页（末页）"]
        );
        assert!(notices("1-3,4-10", 5)[0].starts_with("页码区间 4-10"));
        assert!(notices("1-3", 5).is_empty());
        // 提示不合并：每个区间各提一次
        assert_eq!(notices("3-10,4-99", 5).len(), 2);
    }

    #[test]
    fn pages_spec_errors() {
        assert_eq!(error("", 5), "--pages 缺少值（如 1-3,5,8-）");
        assert_eq!(error("   ", 5), "--pages 缺少值（如 1-3,5,8-）");
        assert_eq!(error("6-9", 5), "起始页非法: 6-9（共 5 页）");
        assert_eq!(error("6-", 5), "页码非法: 6-（共 5 页）——起始页不存在");
        assert_eq!(error("9", 5), "页码非法: 9（共 5 页）");
        assert_eq!(error("0", 5), "页码非法: 0（共 5 页）");
        assert_eq!(error("abc", 5), "页码非法: abc（共 5 页）");
        assert_eq!(error("5-3", 9), "页码区间非法: 5-3");
        assert_eq!(error("5--3", 9), "页码区间非法: 5--3");
        assert_eq!(error("-0", 5), "页码区间非法: -0");
        assert_eq!(error("-", 5), "页码规格非法: -");
        assert_eq!(error("1,,3", 5), "页码规格非法: ");
        // 单页与区间都认 +5（strconv.Atoi 的语义）
        assert_eq!(pages("+2-+3", 5), vec![2, 3]);
    }

    #[test]
    fn page_list_text() {
        assert_eq!(format_page_list(&[2, 5, 7]), "2、5、7");
        assert_eq!(format_page_list(&[]), "");
        let ten: Vec<i64> = (1..=10).collect();
        assert_eq!(format_page_list(&ten), "1、2、3、4、5、6、7、8、9、10");
        let eleven: Vec<i64> = (1..=11).collect();
        assert_eq!(
            format_page_list(&eleven),
            "1、2、3、4、5、6、7、8、9、10、…等 11 页"
        );
    }

    #[test]
    fn size_spec_papers() {
        let portrait = PageSize {
            width_pt: 595.0,
            height_pt: 842.0,
            enforce_orientation: false,
        };
        assert_eq!(parse_page_size_spec("a4"), Ok(portrait));
        assert_eq!(parse_page_size_spec(" A4 "), Ok(portrait));
        // 方向尾缀：强制方向；纸型缺省方向不符时宽高对调
        assert_eq!(
            parse_page_size_spec("a4l"),
            Ok(PageSize {
                width_pt: 842.0,
                height_pt: 595.0,
                enforce_orientation: true,
            })
        );
        assert_eq!(
            parse_page_size_spec("A4P"),
            Ok(PageSize {
                enforce_orientation: true,
                ..portrait
            })
        );
        // Ledger 缺省是横版：尾缀 P 对调成竖版
        assert_eq!(
            parse_page_size_spec("ledgerp"),
            Ok(PageSize {
                width_pt: 792.0,
                height_pt: 1224.0,
                enforce_orientation: true,
            })
        );
        // 名字自己以 L 结尾：整名查得到（Go 把尾缀剥掉，查不到，按 WxH 解析失败）
        assert_eq!(
            parse_page_size_spec("legal"),
            Ok(PageSize {
                width_pt: 612.0,
                height_pt: 1008.0,
                enforce_orientation: false,
            })
        );
        assert!(parse_page_size_spec("legall").unwrap().enforce_orientation);
    }

    #[test]
    fn size_spec_dimensions() {
        // 毫米换算有浮点误差：按相对误差比
        fn assert_size(spec: &str, width: f64, height: f64) {
            let parsed = parse_page_size_spec(spec).expect("尺寸规格");
            assert!(
                (parsed.width_pt - width).abs() < 1e-9 * width.max(1.0),
                "{spec}: 宽 {} ≠ {width}",
                parsed.width_pt
            );
            assert!(
                (parsed.height_pt - height).abs() < 1e-9 * height.max(1.0),
                "{spec}: 高 {} ≠ {height}",
                parsed.height_pt
            );
            assert!(!parsed.enforce_orientation, "{spec}: 不该强制方向");
        }
        assert_size("595x842", 595.0, 842.0);
        assert_size("210x297mm", 210.0 * 72.0 / 25.4, 297.0 * 72.0 / 25.4);
        assert_size("21x29.7CM", 210.0 * 72.0 / 25.4, 297.0 * 72.0 / 25.4);
        assert_size("8.5x11in", 612.0, 792.0);
        assert_size(" 300 x 400 ", 300.0, 400.0);
        // 纸型查不到时落到 WxH 解析，报的是 WxH 的文案
        assert_eq!(
            parse_page_size_spec("a99"),
            Err(
                "--size 需纸型（a4/letter）或 WxH 格式（210x297mm / 595x842），收到: a99"
                    .to_string()
            )
        );
        // 尾缀 L 被当成方向剥掉之后按 WxH 解析：按 "x" 切出来两段、数读不出来
        assert_eq!(
            parse_page_size_spec("xxl"),
            Err("--size 宽高需正数（210x297mm / 595x842），收到: xxl".to_string())
        );
        assert_eq!(
            parse_page_size_spec(""),
            Err("--size 缺少值（纸型如 a4/letter，或 210x297mm / 595x842）".to_string())
        );
        let not_positive = "--size 宽高需正数（210x297mm / 595x842），收到: 0x0";
        assert_eq!(parse_page_size_spec("0x0"), Err(not_positive.to_string()));
        assert_eq!(
            parse_page_size_spec("-5x5"),
            Err("--size 宽高需正数（210x297mm / 595x842），收到: -5x5".to_string())
        );
        assert_eq!(
            parse_page_size_spec("abcx5"),
            Err("--size 宽高需正数（210x297mm / 595x842），收到: abcx5".to_string())
        );
        // Go 的 ParseFloat 放行 NaN 与无穷大，写出来的页面尺寸是坏的；这里不认
        assert!(parse_page_size_spec("nanx5").is_err());
        assert!(parse_page_size_spec("infx5").is_err());
    }

    #[test]
    fn ordered_pages_spec_preserves_order_and_rejects_duplicates() {
        assert_eq!(parse_ordered_pages_spec("3,1,2", 5), Ok(vec![3, 1, 2]));
        assert_eq!(parse_ordered_pages_spec("5-3,1", 5), Ok(vec![5, 4, 3, 1]));
        assert_eq!(parse_ordered_pages_spec("2-4,1", 5), Ok(vec![2, 3, 4, 1]));
        assert!(parse_ordered_pages_spec("2,1,2", 5).is_err());
        assert!(parse_ordered_pages_spec("6,1", 5).is_err());
        assert!(parse_ordered_pages_spec("", 5).is_err());
    }
}
