//! 前端校验：填错就地红字、禁用主按钮——此前要跳到处理台才看到引擎报错。规则照引擎的解析
//! 逐条写，**只做语法与范围**；页数、文件是否存在这类要看文件的事仍交给引擎。铁律：这里
//! 判错的引擎一定也判错——宁可漏判不可误拦。返回空串 = 合法。

use std::path::Path;

use crate::format::human_size;

/// 分卷下限 64KB（引擎同值）
pub const VOLUME_MIN_BYTES: i64 = 65536;

/// 音频码率上限（引擎 parseBitrateStr 同值）
pub const BITRATE_MAX_KBPS: i64 = 3200;

/// 采样率下限
pub const SAMPLE_RATE_MIN_HZ: i64 = 8000;

/// 采样率上限
pub const SAMPLE_RATE_MAX_HZ: i64 = 192000;

/// 视频压缩的 `--target-size` 认识的介质模板（引擎 media/plan.rs 的模板表同表）。比分卷的少
/// fat32 / dvd5 / bd25——那三个只有分卷认得，视频压缩写了会报错
pub const MEDIA_TEMPLATE_NAMES: &[&str] =
    &["gmail", "cd650", "cd", "vcd", "dvd", "dvd9", "bd", "bd50"];

/// 打印密度上限（引擎 imageNew 同值；越界引擎会静默回 300）
pub const NEW_IMAGE_MAX_PPI: i64 = 2400;

/// 分卷体积认识的介质模板名（引擎的模板表同源；视频压缩的见 [`MEDIA_TEMPLATE_NAMES`]）
pub const VOLUME_TEMPLATE_NAMES: &[&str] = &[
    "gmail", "cd650", "cd", "vcd", "fat32", "dvd", "dvd5", "dvd9", "bd", "bd25", "bd50",
];

/// 新建图片认识的纸型（可带 L/P 尾缀定方向）
pub const PAPER_NAMES: &[&str] = &[
    "a0", "a1", "a2", "a3", "a4", "a5", "letter", "legal", "ledger",
];

/// 新建图片认识的色名
pub const NAMED_COLORS: &[&str] = &[
    "white", "black", "red", "green", "blue", "yellow", "cyan", "magenta", "gray", "grey",
    "orange", "purple", "pink", "brown",
];

/// 各算法期望哈希的十六进制位数（`hash --check` 的自动判定同表）
pub const HASH_HEX_LENGTHS: &[(&str, usize)] = &[
    ("crc32", 8),
    ("md5", 32),
    ("sha1", 40),
    ("sha224", 56),
    ("sha256", 64),
    ("sha384", 96),
    ("sha512", 128),
];

/// 一 KB 的字节数
const KILOBYTE: i64 = 1024;

/// 必填项空着时只禁用主按钮、不飘红（一进页面就红一片是噪音）；填了才判对错。
pub fn visible_issue<'a>(issue: &'a str, text: &str) -> &'a str {
    if text.trim().is_empty() {
        return "";
    }
    issue
}

/// 页码规格：`1-3,5,8-`（1 起闭区间；`8-` 到末页；`-5` 首页到 5）。`required` 为假时空串合法。
pub fn validate_pages_spec(spec: &str, required: bool) -> String {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        if required {
            return "页码区间必填，如 1-3,5,8-".to_owned();
        }
        return String::new();
    }
    for token in trimmed.split(',') {
        let token = token.trim();
        if token.is_empty() {
            return "页码区间里有空段（检查逗号）".to_owned();
        }
        let mut bounds = token.splitn(2, '-');
        let from_text = bounds.next().unwrap_or("");
        let to_text = bounds.next().unwrap_or("");
        let has_dash = token.contains('-');
        if !from_text.is_empty() && !to_text.is_empty() {
            // 闭区间
            if !is_positive_int(from_text) || !is_positive_int(to_text) {
                return format!("页码「{token}」要用正整数");
            }
            if to_text.parse::<i64>().unwrap_or(0) < from_text.parse::<i64>().unwrap_or(0) {
                return format!("页码区间「{token}」起点大于终点");
            }
        } else if !from_text.is_empty() && has_dash {
            // 「8-」到末页
            if !is_positive_int(from_text) {
                return format!("页码「{token}」要用正整数");
            }
        } else if !from_text.is_empty() {
            // 单页
            if !is_positive_int(from_text) {
                return format!("页码「{token}」要用正整数");
            }
        } else if !to_text.is_empty() {
            // 「-5」首页到 5
            if !is_positive_int(to_text) {
                return format!("页码「{token}」要用正整数");
            }
        } else {
            return format!("页码「{token}」看不懂，如 1-3,5,8-");
        }
    }
    String::new()
}

/// 统一页面尺寸的自定义宽 / 高（毫米）：正的数字，可以带小数（引擎的 `WxH` 同款语法）。空着不算错——
/// 选没选自定义由调用方判；`side` 是「宽」或「高」，用在文案里
pub fn validate_page_dimension(text: &str, side: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() && value > 0.0 => String::new(),
        Ok(_) => format!("{side}要大于 0（毫米）"),
        Err(_) => format!("{side}要是数字（毫米），如 210"),
    }
}

/// 人读体积：正整数 + 可选单位（B/KB/K/MB/M/GB/G），不写单位=字节。
pub fn parse_byte_size(text: &str) -> Option<i64> {
    let text = text.trim().to_uppercase();
    let (multiplier, digits) =
        if let Some(rest) = text.strip_suffix("KB").or_else(|| text.strip_suffix('K')) {
            (KILOBYTE, rest)
        } else if let Some(rest) = text.strip_suffix("MB").or_else(|| text.strip_suffix('M')) {
            (KILOBYTE * KILOBYTE, rest)
        } else if let Some(rest) = text.strip_suffix("GB").or_else(|| text.strip_suffix('G')) {
            (KILOBYTE * KILOBYTE * KILOBYTE, rest)
        } else if let Some(rest) = text.strip_suffix('B') {
            (1, rest)
        } else {
            (1, text.as_str())
        };
    let value = digits.trim().parse::<i64>().ok()?;
    // 乘法溢出照引擎的口径回绕（i64 乘法不检查）——debug 构建下直接乘会 panic
    (value > 0).then(|| value.wrapping_mul(multiplier))
}

/// 体积输入：正整数 + 可选单位，或分卷认识的介质模板名；`minimum` 大于 0 时不低于它
pub fn validate_byte_size(text: &str, minimum: i64) -> String {
    if VOLUME_TEMPLATE_NAMES.contains(&text.trim().to_lowercase().as_str()) {
        return String::new();
    }
    validate_plain_size(text, minimum)
}

/// 体积输入（不认模板名）：正整数 + 可选单位；`minimum` 大于 0 时不低于它。模板名由调用方按
/// 自己那张表认过了再来——分卷与视频压缩的模板表不是同一张
pub fn validate_plain_size(text: &str, minimum: i64) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "体积必填，如 100MB、2GB、65536".to_owned();
    }
    let Some(size) = parse_byte_size(trimmed) else {
        return "体积要大于 0，如 100MB、2GB、65536".to_owned();
    };
    if minimum > 0 && size < minimum {
        return format!("不能小于 {}（分卷下限）", human_size(minimum as u64));
    }
    String::new()
}

/// 音频码率：数字 + 可选 k，1–3200 kbps（k 的前后允许空白——引擎剥掉 k 之后再去空白）。
/// 带小数、带 bps、非 ASCII 数字都不认，与引擎 `parse_bitrate_str` 同口径
pub fn validate_bitrate(text: &str) -> String {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    let digits = trimmed.strip_suffix('k').unwrap_or(&trimmed).trim();
    if !matches!(digits.parse::<i64>(), Ok(1..=BITRATE_MAX_KBPS)) {
        return format!("码率要 1–{BITRATE_MAX_KBPS} 的数字加 k，如 128k");
    }
    String::new()
}

/// 采样率：8000–192000 Hz 的整数（可以带正负号）。引擎按 `parse_int_strict` 读**整串**——后面跟了
/// 别的字符（`44100Hz`、`44100.0`）就报错，这里同款；0 与留空都是「跟随源」（引擎把 0 当没给）
pub fn validate_sample_rate(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match whole_int(trimmed) {
        Some(0) | Some(SAMPLE_RATE_MIN_HZ..=SAMPLE_RATE_MAX_HZ) => String::new(),
        Some(_) => format!("采样率要 {SAMPLE_RATE_MIN_HZ}–{SAMPLE_RATE_MAX_HZ}，如 44100"),
        None => "采样率要整数 Hz，如 44100".to_owned(),
    }
}

/// 视频压缩目标体积：百分比（大于 0、不超过 100，可以带小数，百分号前允许空白）、体积，
/// 或视频压缩认识的介质模板名——与引擎 `resolve_target_bytes` 同口径
pub fn validate_media_target(text: &str) -> String {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() {
        return "目标体积必填，如 80MB 或 50%".to_owned();
    }
    if let Some(percent_text) = trimmed.strip_suffix('%') {
        if !matches!(
            percent_text.trim().parse::<f64>(),
            Ok(value) if value > 0.0 && value <= 100.0
        ) {
            return "百分比要大于 0、不超过 100，如 50%".to_owned();
        }
        return String::new();
    }
    if MEDIA_TEMPLATE_NAMES.contains(&trimmed.as_str()) {
        return String::new();
    }
    validate_plain_size(&trimmed, 0)
}

/// 新建图片尺寸：WxH 像素 / WxH + mm|cm|in / 纸型（可带 L/P 尾缀）。
pub fn validate_image_size(text: &str) -> String {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() {
        return "尺寸必填，如 800x600 / 55x90mm / a4".to_owned();
    }
    // 先整名查表，再看剥掉方向尾缀（L 横版 / P 竖版）之后的——`legal` 自己以 l 结尾，
    // 先剥尾缀会把一个正经纸型认成格式错误
    let is_paper = PAPER_NAMES.contains(&trimmed.as_str())
        || trimmed
            .strip_suffix(['l', 'p'])
            .is_some_and(|core| PAPER_NAMES.contains(&core));
    if is_paper {
        return String::new();
    }
    let mut sized = trimmed.as_str();
    for suffix in ["mm", "cm", "in"] {
        if let Some(rest) = sized.strip_suffix(suffix) {
            sized = rest;
            break;
        }
    }
    let Some((width_text, height_text)) = sized.split_once('x') else {
        return "尺寸格式不对：800x600 / 55x90mm / a4".to_owned();
    };
    let width = width_text.trim().parse::<f64>();
    let height = height_text.trim().parse::<f64>();
    if !matches!((width, height), (Ok(width), Ok(height)) if width > 0.0 && height > 0.0) {
        return "宽高要是正数，如 800x600".to_owned();
    }
    String::new()
}

/// 新建图片底色：留空透明 / 色名 / RRGGBB[AA]（带不带 # 都行——引擎两种都认，这里不能比引擎严）。
pub fn validate_image_color(text: &str) -> String {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() || trimmed == "transparent" || NAMED_COLORS.contains(&trimmed.as_str()) {
        return String::new();
    }
    let digits = trimmed.strip_prefix('#').unwrap_or(&trimmed);
    if (digits.len() == 6 || digits.len() == 8) && is_hex_digits(digits) {
        return String::new();
    }
    "颜色写色名（red）或 RRGGBB / #RRGGBBAA".to_owned()
}

/// 新建图片会丢透明的三种格式：JPG 没有透明通道、BMP 的透明字节查看器普遍忽略、GIF 调色板量化会丢
const FORMATS_LOSING_ALPHA: [&str; 4] = ["jpg", "jpeg", "bmp", "gif"];

/// 新建图片的名字与底色对不对得上：名字的扩展名是会丢透明的格式、底色又留空或写了透明——
/// 引擎会拒，这里先说出来（只在引擎一定拒的组合上判；支持的格式清单引擎说了算）
pub fn validate_blank_image(name: &str, color: &str) -> String {
    let extension = Path::new(name.trim())
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let color = color.trim();
    if FORMATS_LOSING_ALPHA.contains(&extension.as_str())
        && (color.is_empty() || color.eq_ignore_ascii_case("transparent"))
    {
        return "这个格式存不了透明——填个底色（如 white），或把名字改成 .png".to_owned();
    }
    String::new()
}

/// 打印密度：1–2400 的整数。
pub fn validate_ppi(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !matches!(trimmed.parse::<i64>(), Ok(1..=NEW_IMAGE_MAX_PPI)) {
        return format!("打印密度要 1–{NEW_IMAGE_MAX_PPI} 的整数，如 300");
    }
    String::new()
}

/// 期望哈希：按算法应有的位数，且只能是十六进制。
pub fn validate_hex_hash(text: &str, algorithm: &str) -> String {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(wanted) = hash_hex_length(&algorithm.to_lowercase()) else {
        return String::new();
    };
    if !is_hex_digits(&trimmed) {
        return "期望值只能是十六进制字符（0-9、a-f）".to_owned();
    }
    if trimmed.len() != wanted {
        return format!(
            "{} 的哈希是 {wanted} 位，现在是 {} 位",
            algorithm.to_uppercase(),
            trimmed.len()
        );
    }
    String::new()
}

/// 一种算法的哈希十六进制位数；表里没有的算法是 None
pub fn hash_hex_length(algorithm: &str) -> Option<usize> {
    HASH_HEX_LENGTHS
        .iter()
        .find(|(name, _)| *name == algorithm)
        .map(|(_, length)| *length)
}

fn is_positive_int(text: &str) -> bool {
    matches!(text.parse::<i64>(), Ok(value) if value >= 1)
}

/// 整串是一个整数（引擎 `parse_int_strict` 的口径）：正负号之后全是 ASCII 数字才算；`+8000` 认，
/// 只有一个符号、带小数点、后面跟了别的字符、非 ASCII 数字都不认
fn whole_int(text: &str) -> Option<i64> {
    let digits = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn is_hex_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 页码规格的四种写法都合法；空段、非正整数、起点大于终点各有文案
    #[test]
    fn pages_spec_follows_the_engine_grammar() {
        assert_eq!(validate_pages_spec("1-3,5,8-", true), "");
        assert_eq!(validate_pages_spec(" -5 ", true), "");
        assert_eq!(validate_pages_spec("3", true), "");
        assert_eq!(validate_pages_spec("", false), "");
        assert_eq!(validate_pages_spec("", true), "页码区间必填，如 1-3,5,8-");
        assert_eq!(
            validate_pages_spec("1,,3", true),
            "页码区间里有空段（检查逗号）"
        );
        assert_eq!(validate_pages_spec("0", true), "页码「0」要用正整数");
        assert_eq!(
            validate_pages_spec("5-2", true),
            "页码区间「5-2」起点大于终点"
        );
        assert_eq!(
            validate_pages_spec("-", true),
            "页码「-」看不懂，如 1-3,5,8-"
        );
    }

    /// 人读体积：单位大小写都认、不写单位是字节、零与负数与乱写都不认
    #[test]
    fn byte_size_parses_units() {
        assert_eq!(parse_byte_size("100MB"), Some(100 * 1024 * 1024));
        assert_eq!(parse_byte_size("2g"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(parse_byte_size("65536"), Some(65536));
        assert_eq!(parse_byte_size("1 kb"), Some(1024));
        assert_eq!(parse_byte_size("1B"), Some(1));
        assert_eq!(parse_byte_size("0"), None);
        assert_eq!(parse_byte_size("-5MB"), None);
        assert_eq!(parse_byte_size("abc"), None);
    }

    /// 分卷体积：模板名直接放行；低于 64KB 下限点名下限；空着说要必填
    #[test]
    fn byte_size_validates_against_the_minimum() {
        assert_eq!(validate_byte_size("cd", VOLUME_MIN_BYTES), "");
        assert_eq!(validate_byte_size("300MB", VOLUME_MIN_BYTES), "");
        assert_eq!(validate_byte_size("65536", VOLUME_MIN_BYTES), "");
        assert_eq!(
            validate_byte_size("10KB", VOLUME_MIN_BYTES),
            "不能小于 64KB（分卷下限）"
        );
        assert_eq!(
            validate_byte_size("", VOLUME_MIN_BYTES),
            "体积必填，如 100MB、2GB、65536"
        );
        assert_eq!(
            validate_byte_size("abc", VOLUME_MIN_BYTES),
            "体积要大于 0，如 100MB、2GB、65536"
        );
    }

    /// 码率：与引擎 `parse_bitrate_str` 逐条对过——k 前后的空白认、正负号认；小数、bps、
    /// 非 ASCII 数字、越界都不认
    #[test]
    fn bitrate_matches_the_engine() {
        for accepted in ["64k", " 128K ", "64 k", "+128k", "128", "1", "3200k"] {
            assert_eq!(validate_bitrate(accepted), "", "{accepted:?} 引擎认得");
        }
        for refused in [
            "0", "0k", "3201k", "128kb", "128kbps", "1.5k", "abc", "1_0k", "-128k", "٣٢k",
        ] {
            assert_eq!(
                validate_bitrate(refused),
                "码率要 1–3200 的数字加 k，如 128k",
                "{refused:?}"
            );
        }
        assert_eq!(validate_bitrate(""), "");
    }

    /// 采样率：引擎读整串——带单位、带小数都不认；0 与留空是「跟随源」；越界有文案
    #[test]
    fn sample_rate_reads_the_whole_number_like_the_engine() {
        for accepted in ["44100", "+44100", "044100", "8000", "192000", "0"] {
            assert_eq!(validate_sample_rate(accepted), "", "{accepted:?} 引擎认得");
        }
        assert_eq!(validate_sample_rate(""), "");
        assert_eq!(
            validate_sample_rate("44100Hz"),
            "采样率要整数 Hz，如 44100",
            "此前只看开头的数字，放行了引擎会拒的输入"
        );
        assert_eq!(validate_sample_rate("44100.0"), "采样率要整数 Hz，如 44100");
        assert_eq!(validate_sample_rate("8 000"), "采样率要整数 Hz，如 44100");
        assert_eq!(validate_sample_rate("+"), "采样率要整数 Hz，如 44100");
        assert_eq!(
            validate_sample_rate("7999"),
            "采样率要 8000–192000，如 44100"
        );
        assert_eq!(
            validate_sample_rate("192001"),
            "采样率要 8000–192000，如 44100"
        );
        assert_eq!(
            validate_sample_rate("-44100"),
            "采样率要 8000–192000，如 44100"
        );
        assert_eq!(
            validate_sample_rate("99999999999999999999"),
            "采样率要整数 Hz，如 44100"
        );
    }

    /// 视频目标：百分比（带小数、百分号前有空白都认）、体积、视频压缩自己的模板名都合法；
    /// 分卷才认的模板、零与越界的百分比、乱写都不认
    #[test]
    fn media_target_takes_three_shapes() {
        for accepted in [
            "50%", "50.5%", "50 %", "0.5%", "100%", "80mb", "100 m", "1g", "65536", "gmail",
            "GMAIL", "cd650", "cd", "vcd", "dvd", "dvd9", "bd", "bd50",
        ] {
            assert_eq!(validate_media_target(accepted), "", "{accepted:?} 引擎认得");
        }
        assert_eq!(validate_media_target(""), "目标体积必填，如 80MB 或 50%");
        for refused in [
            "0%", "120%", "100.5%", "dvd5", "fat32", "bd25", "0", "-5", "100x", "abc",
        ] {
            assert_ne!(validate_media_target(refused), "", "{refused:?} 引擎会拒");
        }
        assert_eq!(
            validate_media_target("120%"),
            "百分比要大于 0、不超过 100，如 50%"
        );
        assert_eq!(
            validate_media_target("100x"),
            "体积要大于 0，如 100MB、2GB、65536"
        );
    }

    /// 体积的乘法溢出不 panic（照引擎的口径回绕）
    #[test]
    fn huge_sizes_do_not_panic() {
        let _ = parse_byte_size("9223372036854775807GB");
        assert_eq!(validate_byte_size("9223372036854775807GB", 0), "");
    }

    /// 图片尺寸、颜色、密度
    #[test]
    fn image_rules_match_the_engine() {
        assert_eq!(validate_image_size("800x600"), "");
        assert_eq!(validate_image_size("55x90mm"), "");
        assert_eq!(validate_image_size("a4l"), "");
        assert_eq!(validate_image_size("legal"), "", "自己以 l 结尾的纸型");
        assert_eq!(validate_image_size("legalP"), "");
        assert_eq!(
            validate_image_size("800"),
            "尺寸格式不对：800x600 / 55x90mm / a4"
        );
        assert_eq!(validate_image_color(""), "");
        assert_eq!(validate_image_color("transparent"), "");
        assert_eq!(validate_image_color("#1A2B3C4D"), "", "八位带透明度也算");
        assert_eq!(
            validate_image_color("#12345"),
            "颜色写色名（red）或 RRGGBB / #RRGGBBAA"
        );
        assert_eq!(
            validate_image_color("#RRGGBB"),
            "颜色写色名（red）或 RRGGBB / #RRGGBBAA",
            "占位的字母不是十六进制"
        );
        // 不带 # 的十六进制引擎也认——不能在这里拦（此前要求必须带 #，是把引擎认得的说成错的）
        assert_eq!(validate_image_color("1A2B3C"), "");
        assert_eq!(validate_image_color("ff000080"), "");
        assert_eq!(
            validate_image_color("#12345"),
            "颜色写色名（red）或 RRGGBB / #RRGGBBAA"
        );
        assert_eq!(validate_ppi("300"), "");
        assert_eq!(validate_ppi("0"), "打印密度要 1–2400 的整数，如 300");
    }

    /// 新建图片：会丢透明的格式配透明底色才拦，其余交给引擎
    #[test]
    fn blank_images_refuse_transparent_jpegs_only() {
        assert_eq!(validate_blank_image("", ""), "", "没填名字 = 默认的 png");
        assert_eq!(validate_blank_image("空白图.png", ""), "");
        assert_eq!(validate_blank_image("photo.JPG", "white"), "");
        assert_eq!(
            validate_blank_image("photo.jpg", "Transparent"),
            "这个格式存不了透明——填个底色（如 white），或把名字改成 .png"
        );
        assert_eq!(
            validate_blank_image("x.jpeg", ""),
            "这个格式存不了透明——填个底色（如 white），或把名字改成 .png"
        );
        assert_eq!(
            validate_blank_image("x.bmp", ""),
            "这个格式存不了透明——填个底色（如 white），或把名字改成 .png"
        );
        // 不认识的扩展名不在这里判：引擎报「输出格式不支持」
        assert_eq!(validate_blank_image("x.xyz", ""), "");
    }

    /// 期望哈希按算法的位数判
    #[test]
    fn hex_hash_counts_digits() {
        assert_eq!(
            validate_hex_hash("abc", "sha256"),
            "SHA256 的哈希是 64 位，现在是 3 位"
        );
        assert_eq!(
            validate_hex_hash("zz", "md5"),
            "期望值只能是十六进制字符（0-9、a-f）"
        );
        assert_eq!(
            validate_hex_hash("a".repeat(32).as_str(), "crc32"),
            "CRC32 的哈希是 8 位，现在是 32 位"
        );
    }

    /// 整串整数：正负号认，只带符号 / 带小数 / 带别的字符 / 非 ASCII 数字都不认
    #[test]
    fn whole_int_reads_only_whole_numbers() {
        assert_eq!(whole_int("44100"), Some(44_100));
        assert_eq!(whole_int("+8000"), Some(8000));
        assert_eq!(whole_int("-12"), Some(-12));
        assert_eq!(whole_int("+"), None);
        assert_eq!(whole_int("--3"), None);
        assert_eq!(whole_int("44100Hz"), None);
        assert_eq!(whole_int("44100.0"), None);
        assert_eq!(whole_int("٣٢"), None);
        assert_eq!(whole_int(""), None);
    }

    /// 自定义页面尺寸：正数与正的小数合法；零、负数、不是数字各有文案；空着不判
    #[test]
    fn page_dimension_is_a_positive_number() {
        assert_eq!(validate_page_dimension("210", "宽"), "");
        assert_eq!(validate_page_dimension(" 297.5 ", "高"), "");
        assert_eq!(validate_page_dimension("", "宽"), "");
        assert_eq!(validate_page_dimension("0", "宽"), "宽要大于 0（毫米）");
        assert_eq!(validate_page_dimension("-3", "高"), "高要大于 0（毫米）");
        assert_eq!(validate_page_dimension("inf", "宽"), "宽要大于 0（毫米）");
        assert_eq!(
            validate_page_dimension("wide", "宽"),
            "宽要是数字（毫米），如 210"
        );
    }

    /// 必填项空着只禁用不飘红
    #[test]
    fn visible_issue_waits_for_text() {
        assert_eq!(visible_issue("不对", ""), "");
        assert_eq!(visible_issue("不对", " x "), "不对");
    }
}
