//! 新建空白占位图：纯色或透明；像素 / 物理尺寸 + 分辨率 / 纸型三种定尺寸形态。
//!
//! 透明按编码器的真实能力划线：png / webp / tiff 保真；jpg 没有通道、bmp 的 alpha 字节查看器
//! 普遍忽略、gif 调色板量化会丢——所以这三种配透明直接报错，不静默丢。

use image::{ImageBuffer, Rgba, RgbaImage};

use crate::archive::EngineError;
use crate::contract::gopath;

use super::ImageResult;
use super::codec::{self, is_supported_output, normalize_format};
use super::geometry::dimension_issue;

/// 物理尺寸缺省分辨率（300 = 印刷标准，同 resize --ppi）
pub const DEFAULT_PPI: i64 = 300;

/// 常用纸型（pt，竖版基准；与 pdf resize 家族同一张表——尾缀 L / P 定方向）
const PAPER_SIZES: [(&str, (f64, f64)); 9] = [
    ("a0", (2384.0, 3370.0)),
    ("a1", (1684.0, 2384.0)),
    ("a2", (1191.0, 1684.0)),
    ("a3", (842.0, 1191.0)),
    ("a4", (595.0, 842.0)),
    ("a5", (420.0, 595.0)),
    ("letter", (612.0, 792.0)),
    ("legal", (612.0, 1008.0)),
    ("ledger", (1224.0, 792.0)),
];

/// 常用色名（CSS 基础集子集）
const NAMED_COLORS: [(&str, [u8; 3]); 14] = [
    ("white", [255, 255, 255]),
    ("black", [0, 0, 0]),
    ("red", [255, 0, 0]),
    ("green", [0, 128, 0]),
    ("blue", [0, 0, 255]),
    ("yellow", [255, 255, 0]),
    ("cyan", [0, 255, 255]),
    ("magenta", [255, 0, 255]),
    ("gray", [128, 128, 128]),
    ("grey", [128, 128, 128]),
    ("orange", [255, 165, 0]),
    ("purple", [128, 0, 128]),
    ("pink", [255, 192, 203]),
    ("brown", [165, 42, 42]),
];

/// 纸型的点数换算成像素：pt ÷ 72 × ppi
const POINTS_PER_INCH: f64 = 72.0;

/// 新建空白图。`size_spec`：`<WxH>` 像素 | `<WxH><mm|cm|in>`（ppi 换算）| 纸型（a4 / a4l / letter…）；
/// `color_spec`：transparent（缺省）| 色名 | `#RRGGBB[AA]`
pub(crate) fn new_blank(
    output: &str,
    size_spec: &str,
    color_spec: &str,
    ppi: i64,
    quality: i64,
) -> Result<ImageResult, EngineError> {
    let (width, height) = parse_size_spec(size_spec, ppi)?;
    // 手滑多写几个零（1e9x1e9）：挡在分配之前——分配失败的进程是直接中止的，兜不成 JSON
    if let Some(reason) = dimension_issue(width, height) {
        return Err(EngineError::Message(reason));
    }
    let fill = parse_color_spec(color_spec)?;
    let output_format = output_format_of(output);
    if !is_supported_output(&output_format) {
        return Err(EngineError::Message(format!(
            "输出格式不支持: {output_format}（支持 jpg/png/webp/bmp/tiff/gif）"
        )));
    }
    let output_format = normalize_format(&output_format);
    if fill.is_none() && format_loses_alpha(&output_format) {
        return Err(EngineError::Message(format!(
            ".{output_format} 不保真透明——用 .png/.webp/.tiff 或 --color 指定底色"
        )));
    }
    let transparent = Rgba([0, 0, 0, 0]);
    let pixels: RgbaImage = ImageBuffer::from_pixel(
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
        fill.map_or(transparent, Rgba),
    );
    let encoded = codec::encode_image(&pixels, &output_format, quality_byte(quality))?;
    codec::write_file(output, &encoded, super::CREATE_FILE_MODE)?;
    Ok(ImageResult::new(
        output,
        output,
        "blank",
        &output_format,
        (
            u32::try_from(width).unwrap_or(u32::MAX),
            u32::try_from(height).unwrap_or(u32::MAX),
        ),
        (0, i64::try_from(encoded.len()).unwrap_or(i64::MAX)),
    ))
}

/// 输出格式：扩展名小写（`jpeg` 归 `jpg`），没有扩展名缺省 png
fn output_format_of(output: &str) -> String {
    let extension = gopath::ext(output);
    match extension.trim_start_matches('.').to_lowercase().as_str() {
        "" => "png".to_string(),
        "jpeg" => "jpg".to_string(),
        other => other.to_string(),
    }
}

/// 该格式的编码路径会丢 alpha（jpg 无通道；bmp 32 位的 alpha 字节查看器普遍忽略；gif 调色板量化丢弃）
fn format_loses_alpha(format: &str) -> bool {
    matches!(format, "jpg" | "bmp" | "gif")
}

/// 尺寸规格：`<800x600>` 像素 | `<55x90mm|cm|in>`（ppi 换算）| `<a4|a4l|letter…>`（pt → ppi 换算）
pub fn parse_size_spec(spec: &str, ppi: i64) -> Result<(i64, i64), String> {
    let trimmed = spec.trim().to_lowercase();
    if trimmed.is_empty() {
        return Err("缺少尺寸（如 800x600 / 55x90mm --ppi 300 / a4）".to_string());
    }
    let ppi = super::physical_ppi(ppi);
    // 纸型（可带 L / P 尾缀）。先整名查表，再剥尾缀——`legal` 这种自己以 l 结尾的名字才不会被误剥
    if let Some(paper) = paper_size(&trimmed) {
        return Ok(paper_pixels(paper, ppi));
    }
    let stripped = trimmed
        .strip_suffix('l')
        .or_else(|| trimmed.strip_suffix('p'));
    if let Some(paper_name) = stripped
        && let Some(paper) = paper_size(paper_name)
    {
        return Ok(paper_pixels(apply_orientation_suffix(&trimmed, paper), ppi));
    }
    // 数字 WxH[单位]
    let unit = ["mm", "cm", "in"]
        .into_iter()
        .find(|suffix| trimmed.ends_with(suffix));
    let numbers = unit.map_or(trimmed.as_str(), |suffix| {
        trimmed.strip_suffix(suffix).unwrap_or(trimmed.as_str())
    });
    let Some((width_text, height_text)) = numbers.split_once('x') else {
        return Err(format!(
            "尺寸规格非法: {spec}（像素 800x600 / 物理 55x90mm + --ppi / 纸型 a4）"
        ));
    };
    // 有限才算数：inf 转整数是饱和的，放过去就是一张 4294967295 像素宽的图
    let parse_positive = |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value > 0.0)
    };
    let (Some(width_value), Some(height_value)) =
        (parse_positive(width_text), parse_positive(height_text))
    else {
        return Err(format!("尺寸需正数: {spec}"));
    };
    // 缺省像素；物理单位按 ppi 换算成每单位多少像素
    let pixels_per_unit = match unit {
        Some("mm") => ppi as f64 / 25.4,
        Some("cm") => ppi as f64 / 2.54,
        Some("in") => ppi as f64,
        _ => 1.0,
    };
    Ok((
        pixels_round(width_value * pixels_per_unit),
        pixels_round(height_value * pixels_per_unit),
    ))
}

/// 纸型的点数换算成像素：pt ÷ 72 × ppi
fn paper_pixels(paper: (f64, f64), ppi: i64) -> (i64, i64) {
    let points = ppi as f64 / POINTS_PER_INCH;
    (
        pixels_round(paper.0 * points),
        pixels_round(paper.1 * points),
    )
}

fn paper_size(name: &str) -> Option<(f64, f64)> {
    PAPER_SIZES
        .iter()
        .find(|(paper, _)| *paper == name)
        .map(|(_, size)| *size)
}

/// 尾缀 `l`（横版）/ `p`（竖版）与纸型基准方向不一致时对调
fn apply_orientation_suffix(name: &str, mut size: (f64, f64)) -> (f64, f64) {
    let landscape = name.ends_with('l');
    let portrait = name.ends_with('p');
    if (landscape && size.0 < size.1) || (portrait && size.0 > size.1) {
        std::mem::swap(&mut size.0, &mut size.1);
    }
    size
}

/// 颜色规格：transparent（缺省，返回 `None` 表示全透明）/ 色名 / `#RRGGBB[AA]` / `RRGGBB`
pub fn parse_color_spec(spec: &str) -> Result<Option<[u8; 4]>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("transparent") {
        return Ok(None);
    }
    if let Some((_, rgb)) = NAMED_COLORS
        .iter()
        .find(|(name, _)| *name == trimmed.to_lowercase().as_str())
    {
        return Ok(Some([rgb[0], rgb[1], rgb[2], u8::MAX]));
    }
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let is_hex = hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    match (hex.len(), is_hex) {
        (6, true) => {
            let rgb = parse_hex_rgb(hex);
            Ok(Some([rgb[0], rgb[1], rgb[2], u8::MAX]))
        }
        (8, true) => {
            let rgb = parse_hex_rgb(hex);
            let alpha = u8::from_str_radix(&hex[6..8], 16).unwrap_or(u8::MAX);
            Ok(Some([rgb[0], rgb[1], rgb[2], alpha]))
        }
        (6, false) => Err(format!("颜色需 transparent/色名/#RRGGBB，收到: {spec}")),
        (8, false) => Err(format!("颜色需 transparent/色名/#RRGGBB[AA]，收到: {spec}")),
        _ => Err(format!(
            "颜色需 transparent/色名/#RRGGBB（6 位）或 #RRGGBBAA（8 位），收到: {spec}"
        )),
    }
}

/// 前 6 个十六进制字符的 RGB
fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let channel = |start: usize| u8::from_str_radix(&hex[start..start + 2], 16).unwrap_or(0);
    [channel(0), channel(2), channel(4)]
}

/// 半值进位取整（至少 1 像素）
fn pixels_round(value: f64) -> i64 {
    let pixels = (value + 0.5) as i64;
    pixels.max(1)
}

fn quality_byte(quality: i64) -> u8 {
    u8::try_from(quality).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_specs_in_three_shapes() {
        assert_eq!(parse_size_spec("800x600", 0), Ok((800, 600)));
        assert_eq!(parse_size_spec("55x90mm", 300), Ok((650, 1063)));
        assert_eq!(parse_size_spec("5.5x9cm", 300), Ok((650, 1063)));
        assert_eq!(parse_size_spec("2x3in", 72), Ok((144, 216)));
        // 没给 ppi：缺省 300
        assert_eq!(parse_size_spec("25.4x25.4mm", 0), Ok((300, 300)));
        // 纸型：pt → px；尾缀定方向
        assert_eq!(parse_size_spec("a4", 72), Ok((595, 842)));
        assert_eq!(parse_size_spec("A4L", 72), Ok((842, 595)));
        assert_eq!(parse_size_spec("a4p", 72), Ok((595, 842)));
        assert_eq!(parse_size_spec("ledger", 72), Ok((1224, 792)));
        assert_eq!(parse_size_spec("ledgerp", 72), Ok((792, 1224)));
        // 自己以 l 结尾的纸型名不会被当成横版尾缀
        assert_eq!(parse_size_spec("legal", 72), Ok((612, 1008)));
        assert_eq!(parse_size_spec("legall", 72), Ok((1008, 612)));
    }

    #[test]
    fn bad_size_specs_report_the_spec() {
        assert_eq!(
            parse_size_spec("  ", 0),
            Err("缺少尺寸（如 800x600 / 55x90mm --ppi 300 / a4）".to_string())
        );
        assert!(
            parse_size_spec("abc", 0)
                .unwrap_err()
                .starts_with("尺寸规格非法: abc")
        );
        assert!(
            parse_size_spec("800", 0)
                .unwrap_err()
                .starts_with("尺寸规格非法: 800")
        );
        assert!(
            parse_size_spec("0x10", 0)
                .unwrap_err()
                .starts_with("尺寸需正数: 0x10")
        );
        assert!(
            parse_size_spec("10x-1", 0)
                .unwrap_err()
                .starts_with("尺寸需正数: 10x-1")
        );
        // 极小的物理尺寸至少 1 像素
        assert_eq!(parse_size_spec("0.0001x0.0001in", 72), Ok((1, 1)));
        // 无穷大不是正数
        assert!(
            parse_size_spec("infx4", 0)
                .unwrap_err()
                .starts_with("尺寸需正数: infx4")
        );
    }

    /// 尺寸上限：正经大图（A0 @ 300ppi）照出；大得离谱的报一句人话、不留产物——此前是申请
    /// 几十 GB 的缓冲，分配失败进程就中止了（exit 134、stdout 零字节）
    #[test]
    fn absurd_sizes_are_refused_before_allocating() {
        assert_eq!(
            parse_size_spec("a0", DEFAULT_PPI),
            Ok((9933, 14042)),
            "纸型缺省 300ppi 仍在上限之内"
        );
        let output =
            std::env::temp_dir().join(format!("zpack-newblank-{}-huge.png", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let output = output.to_string_lossy().into_owned();
        let reason = new_blank(&output, "1e9x1e9", "red", 0, 0).unwrap_err();
        assert!(
            reason
                .to_string()
                .starts_with("尺寸超出上限（1000000000×1000000000）：每边最多 65535 像素"),
            "{reason}"
        );
        assert!(!std::path::Path::new(&output).exists(), "不留产物");
        let reason = new_blank(&output, "infx4", "", 0, 0).unwrap_err();
        assert!(reason.to_string().starts_with("尺寸需正数: infx4"));
        assert!(!std::path::Path::new(&output).exists());
    }

    #[test]
    fn color_specs() {
        assert_eq!(parse_color_spec(""), Ok(None));
        assert_eq!(parse_color_spec(" Transparent "), Ok(None));
        assert_eq!(parse_color_spec("red"), Ok(Some([255, 0, 0, 255])));
        assert_eq!(parse_color_spec("GREY"), Ok(Some([128, 128, 128, 255])));
        assert_eq!(
            parse_color_spec("#1a2b3c"),
            Ok(Some([0x1a, 0x2b, 0x3c, 255]))
        );
        assert_eq!(
            parse_color_spec("1A2B3C"),
            Ok(Some([0x1a, 0x2b, 0x3c, 255]))
        );
        assert_eq!(
            parse_color_spec("#1a2b3c80"),
            Ok(Some([0x1a, 0x2b, 0x3c, 0x80]))
        );
        assert_eq!(
            parse_color_spec("nosuch"),
            Err("颜色需 transparent/色名/#RRGGBB，收到: nosuch".to_string())
        );
        assert_eq!(
            parse_color_spec("zzzzzz"),
            Err("颜色需 transparent/色名/#RRGGBB，收到: zzzzzz".to_string())
        );
        assert_eq!(
            parse_color_spec("zzzzzzzz"),
            Err("颜色需 transparent/色名/#RRGGBB[AA]，收到: zzzzzzzz".to_string())
        );
        assert_eq!(
            parse_color_spec("#12345"),
            Err(
                "颜色需 transparent/色名/#RRGGBB（6 位）或 #RRGGBBAA（8 位），收到: #12345"
                    .to_string()
            )
        );
    }

    #[test]
    fn output_formats_default_and_normalize() {
        assert_eq!(output_format_of("/tmp/a.PNG"), "png");
        assert_eq!(output_format_of("/tmp/a.jpeg"), "jpg");
        assert_eq!(output_format_of("/tmp/a"), "png");
        assert_eq!(output_format_of("/tmp.a/"), "png");
        assert!(format_loses_alpha("jpg"));
        assert!(!format_loses_alpha("webp"));
    }
}
