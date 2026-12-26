//! 离线 OCR 与自动/交互区域打码引擎（零联网、零外置依赖）：
//! - **单文件内嵌纯 Rust 引擎（PP-OCRv5-mobile）**：纯 Rust SIMD 推理（`rusto-core` + `rusto-nn`），
//!   构建期通过 `include_bytes!` 静态嵌进二进制、运行期内存直载（`Model::from_bytes`），覆盖简繁中文、英文、数字与日文假名；
//! - **系统原生引擎**：Windows WinRT `Windows.Media.Ocr` / macOS Apple `Vision` / Linux `tesseract`；
//! - **自动调度**：Windows / Linux 优先内置 PP-OCRv5（阅读顺序与中文准确度显著优于 WinRT 且免语言包/外置工具），
//!   macOS 优先 Apple Vision（失败自动回退内置 PP-OCRv5）；亦支持 `--engine builtin|system` 显式指定。

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder as _, Rgba, RgbaImage, imageops};

use crate::archive::EngineError;
use crate::contract::json::Json;

use super::ocr_builtin;

/// 单次离线 OCR 调用超时时间
const OCR_TIMEOUT: Duration = Duration::from_secs(60);

/// 识别出的单块文本与像素级外接矩形
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrBox {
    pub text: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// `true` 表示整行包围盒，`false` 表示词级包围盒
    pub is_line: bool,
}

impl OcrBox {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("text", Json::str(self.text.clone())),
            ("x", Json::Int(i64::from(self.x))),
            ("y", Json::Int(i64::from(self.y))),
            ("width", Json::Int(i64::from(self.width))),
            ("height", Json::Int(i64::from(self.height))),
            ("granularity", Json::str(if self.is_line { "line" } else { "word" })),
        ])
    }
}

/// 单个手动/OCR 区域打码指令
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedactMode {
    Mosaic,
    Blur,
    Solid,
}

impl RedactMode {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "mosaic" | "pixelate" => Some(Self::Mosaic),
            "blur" | "gaussian" => Some(Self::Blur),
            "solid" | "color" | "fill" | "rect" => Some(Self::Solid),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mosaic => "mosaic",
            Self::Blur => "blur",
            Self::Solid => "solid",
        }
    }
}

/// 纯色遮盖缺省填充色（不透明墨黑）
const DEFAULT_SOLID_RGBA: [u8; 4] = [0x11, 0x18, 0x27, 0xFF];

/// 解析纯色块颜色串（支持 `#RGB` / `#RRGGBB` / `#RRGGBBAA`、免 `#` 十六进制与常用英文色名）
fn parse_solid_color_spec(raw: &str) -> Result<[u8; 4], String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_SOLID_RGBA);
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "black" => return Ok([0, 0, 0, 255]),
        "white" => return Ok([255, 255, 255, 255]),
        "gray" | "grey" => return Ok([128, 128, 128, 255]),
        "red" => return Ok([220, 38, 38, 255]),
        "blue" => return Ok([37, 99, 235, 255]),
        "green" => return Ok([22, 163, 74, 255]),
        "yellow" => return Ok([250, 204, 21, 255]),
        _ => {}
    }
    let hex = lower.strip_prefix('#').unwrap_or(&lower);
    let parse_byte = |slice: &str| {
        u8::from_str_radix(slice, 16).map_err(|_| format!("打码颜色格式非法: {raw}"))
    };
    match hex.len() {
        3 => {
            let bytes = hex.as_bytes();
            let expand = |ch: u8| -> Result<u8, String> {
                let pair = [ch, ch];
                let text = std::str::from_utf8(&pair)
                    .map_err(|_| format!("打码颜色格式非法: {raw}"))?;
                parse_byte(text)
            };
            Ok([expand(bytes[0])?, expand(bytes[1])?, expand(bytes[2])?, 255])
        }
        6 => Ok([
            parse_byte(&hex[0..2])?,
            parse_byte(&hex[2..4])?,
            parse_byte(&hex[4..6])?,
            255,
        ]),
        8 => Ok([
            parse_byte(&hex[0..2])?,
            parse_byte(&hex[2..4])?,
            parse_byte(&hex[4..6])?,
            parse_byte(&hex[6..8])?,
        ]),
        _ => Err(format!("打码颜色需 #RRGGBB 或常用色名，收到: {raw}")),
    }
}

/// 区域打码矩形规格
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedactRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub mode: RedactMode,
    /// 马赛克块边长（px，0=自动）或高斯模糊半径（px，0=默认 16）
    pub strength: u32,
    /// 纯色遮盖 RGBA 颜色（仅 `RedactMode::Solid` 且 `!auto_color` 时生效）
    pub color: [u8; 4],
    /// `true` 时按该框外圈 2px 周边像素的中位数自动采样底色（`solid:auto`）
    pub auto_color: bool,
}

impl RedactRegion {
    /// 解析 `x,y,w,h[:mosaic|blur|solid[:强度|#RRGGBB|auto]]`
    pub fn parse_spec(spec: &str) -> Result<Self, String> {
        let mut sections = spec.trim().split(':');
        let coords_part = sections.next().unwrap_or("").trim();
        let mode_part = sections.next().unwrap_or("").trim();
        let param_part = sections.next().unwrap_or("").trim();
        if sections.next().is_some() {
            return Err(format!("打码区域格式错误（过多冒号）: {spec}"));
        }
        let coords: Vec<&str> = coords_part.split(',').map(str::trim).collect();
        if coords.len() != 4 {
            return Err(format!(
                "打码区域需 x,y,w,h[:mosaic|blur|solid[:强度|#RRGGBB|auto]]，收到: {spec}"
            ));
        }
        let x = coords[0]
            .parse::<u32>()
            .map_err(|_| format!("打码起点 x 非法: {}", coords[0]))?;
        let y = coords[1]
            .parse::<u32>()
            .map_err(|_| format!("打码起点 y 非法: {}", coords[1]))?;
        let width = coords[2]
            .parse::<u32>()
            .map_err(|_| format!("打码宽度 w 非法: {}", coords[2]))?;
        let height = coords[3]
            .parse::<u32>()
            .map_err(|_| format!("打码高度 h 非法: {}", coords[3]))?;
        if width == 0 || height == 0 {
            return Err(format!("打码区域宽高必须大于 0: {spec}"));
        }
        let mode = RedactMode::parse(mode_part)
            .ok_or_else(|| format!("打码方式需 mosaic、blur 或 solid，收到: {mode_part}"))?;
        let (strength, color, auto_color) = match mode {
            RedactMode::Solid => {
                let lower_param = param_part.to_ascii_lowercase();
                if matches!(lower_param.as_str(), "auto" | "bg" | "match") {
                    (0, DEFAULT_SOLID_RGBA, true)
                } else {
                    (0, parse_solid_color_spec(param_part)?, false)
                }
            }
            RedactMode::Mosaic | RedactMode::Blur => {
                let parsed = if param_part.is_empty() {
                    0
                } else {
                    param_part
                        .parse::<u32>()
                        .map_err(|_| format!("打码强度需非负整数，收到: {param_part}"))?
                };
                (parsed, DEFAULT_SOLID_RGBA, false)
            }
        };
        Ok(Self {
            x,
            y,
            width,
            height,
            mode,
            strength,
            color,
            auto_color,
        })
    }
}

/// 手动/组合区域打码结果
#[derive(Debug, Clone)]
pub struct RedactImageReport {
    pub input: String,
    pub output: String,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub region_count: usize,
    pub size_bytes: i64,
}

impl RedactImageReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("target_format", Json::str(self.format.clone())),
            ("width", Json::Int(i64::from(self.width))),
            ("height", Json::Int(i64::from(self.height))),
            ("redacted_count", Json::Int(self.region_count as i64)),
            ("output_size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 离线 OCR 引擎选择策略
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OcrEnginePreference {
    /// 自动优选：Windows/Linux 优先单文件内嵌 PP-OCRv5；macOS 优先 Apple Vision 并以内置 PP-OCRv5 兜底
    #[default]
    Auto,
    /// 强制使用单文件内嵌的纯 Rust PP-OCRv5-mobile
    Builtin,
    /// 强制使用操作系统原生 OCR（Windows WinRT / macOS Vision / Linux tesseract）
    System,
}

impl OcrEnginePreference {
    pub fn parse(spec: &str) -> Option<Self> {
        match spec.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "builtin" | "embedded" | "ppocr" | "ppocrv5" | "local" => Some(Self::Builtin),
            "system" | "os" | "native" | "winrt" | "vision" | "tesseract" => Some(Self::System),
            _ => None,
        }
    }
}

/// 系统与内置离线 OCR 可用性探测报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrDetectReport {
    pub available: bool,
    pub engine: &'static str,
    pub builtin_available: bool,
    pub builtin_model: &'static str,
    pub system_available: bool,
    pub system_engine: &'static str,
    pub languages: Vec<String>,
    pub note: String,
}

impl OcrDetectReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("available", Json::Bool(self.available)),
            ("engine", Json::str(self.engine)),
            ("builtin_available", Json::Bool(self.builtin_available)),
            ("builtin_model", Json::str(self.builtin_model)),
            ("system_available", Json::Bool(self.system_available)),
            ("system_engine", Json::str(self.system_engine)),
            (
                "languages",
                Json::Array(self.languages.iter().cloned().map(Json::str).collect()),
            ),
        ];
        if !self.note.is_empty() {
            fields.push(("note", Json::str(self.note.clone())));
        }
        Json::object(fields)
    }
}

/// 自动打码匹配规则集
#[derive(Debug, Clone, Default)]
pub struct RedactRules {
    pub all_text: bool,
    pub phone: bool,
    pub email: bool,
    pub long_digits: bool,
    pub keywords: Vec<String>,
}

impl RedactRules {
    pub fn is_active(&self) -> bool {
        self.all_text || self.phone || self.email || self.long_digits || !self.keywords.is_empty()
    }

    /// 解析逗号分隔的规则名：`phone,email,digits`、`all`（全部隐私类）或 `all-text`（全部文字）
    pub fn parse_spec(spec: &str) -> Self {
        let mut rules = Self::default();
        for token in spec.split(',') {
            match token.trim().to_ascii_lowercase().as_str() {
                "" | "none" => {}
                "all-text" | "text" => {
                    rules.all_text = true;
                }
                "all" => {
                    rules.phone = true;
                    rules.email = true;
                    rules.long_digits = true;
                }
                "phone" | "mobile" | "tel" => rules.phone = true,
                "email" | "mail" => rules.email = true,
                "digits" | "number" | "card" | "id" => rules.long_digits = true,
                custom => rules.keywords.push(custom.to_string()),
            }
        }
        rules
    }
}

/// OCR 识别（及可选打码/落盘）完整报告
#[derive(Debug, Clone)]
pub struct OcrReport {
    pub input: String,
    pub output: Option<String>,
    pub engine: &'static str,
    pub text: String,
    pub line_count: usize,
    pub char_count: usize,
    pub redacted_count: usize,
    pub boxes: Vec<OcrBox>,
    pub matched_boxes: Vec<OcrBox>,
}

impl OcrReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![("input", Json::str(self.input.clone()))];
        if let Some(ref out) = self.output {
            fields.push(("output", Json::str(out.clone())));
        }
        fields.extend([
            ("engine", Json::str(self.engine)),
            ("line_count", Json::Int(self.line_count as i64)),
            ("char_count", Json::Int(self.char_count as i64)),
            ("redacted_count", Json::Int(self.redacted_count as i64)),
            ("text", Json::str(self.text.clone())),
            (
                "boxes",
                Json::Array(self.boxes.iter().map(OcrBox::to_json).collect()),
            ),
            (
                "matched_boxes",
                Json::Array(self.matched_boxes.iter().map(OcrBox::to_json).collect()),
            ),
        ]);
        Json::object(fields)
    }
}

/// 探测当前环境的离线 OCR 可用性（单文件内嵌 PP-OCRv5 + 操作系统原生 OCR）
pub fn detect_ocr() -> OcrDetectReport {
    let builtin_available = ocr_builtin::is_embedded_available();
    let builtin_model = if builtin_available {
        ocr_builtin::BUILTIN_OCR_MODEL
    } else {
        ""
    };
    let (system_available, system_engine, system_languages, system_note) = detect_system_ocr();

    let builtin_languages = || {
        vec![
            "zh-Hans".to_string(),
            "zh-Hant".to_string(),
            "en".to_string(),
            "ja".to_string(),
        ]
    };

    if builtin_available {
        return OcrDetectReport {
            available: true,
            engine: ocr_builtin::BUILTIN_OCR_ENGINE,
            builtin_available: true,
            builtin_model,
            system_available,
            system_engine,
            languages: builtin_languages(),
            note: String::new(),
        };
    }

    OcrDetectReport {
        available: system_available,
        engine: system_engine,
        builtin_available: false,
        builtin_model: "",
        system_available,
        system_engine,
        languages: system_languages,
        note: system_note,
    }
}

fn detect_system_ocr() -> (bool, &'static str, Vec<String>, String) {
    if cfg!(windows) {
        let script = "Add-Type -AssemblyName System.Runtime.WindowsRuntime; \
            $null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType = WindowsRuntime]; \
            [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
            [Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages | ForEach-Object { $_.LanguageTag }";
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        return match crate::process::run(&mut cmd, "WinRT OCR", Some(Duration::from_secs(15))) {
            Ok(out) if out.exit_code == 0 => {
                let langs: Vec<String> = out
                    .stdout_text()
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                let available = !langs.is_empty();
                (
                    available,
                    "windows-winrt",
                    langs,
                    if available {
                        String::new()
                    } else {
                        "系统未安装任何离线 OCR 语言包（可在 Windows 语言设置中添加）".to_string()
                    },
                )
            }
            _ => (
                false,
                "windows-winrt",
                Vec::new(),
                "无法调用 Windows WinRT OCR 组件".to_string(),
            ),
        };
    }

    if cfg!(target_os = "macos") {
        let available = Path::new("/usr/bin/osascript").is_file();
        return (
            available,
            "macos-vision",
            if available {
                vec![
                    "zh-Hans".to_string(),
                    "zh-Hant".to_string(),
                    "en-US".to_string(),
                ]
            } else {
                Vec::new()
            },
            String::new(),
        );
    }

    if let Some(tess) = crate::office::process::find_on_path(&["tesseract"]) {
        (true, "tesseract", vec!["auto".to_string()], tess)
    } else {
        (
            false,
            "tesseract",
            Vec::new(),
            "Linux 离线识字需本机安装 tesseract-ocr".to_string(),
        )
    }
}

/// 对任意支持的图片文件（含 SVG/PSD/ICNS/QOI/HEIC/PNG/JPG 等）执行离线识字及可选自动打码（自动优选引擎）
pub fn run_image_ocr(
    input: &str,
    output: Option<&str>,
    redact: &RedactRules,
    quality: u8,
) -> Result<OcrReport, EngineError> {
    run_image_ocr_with_engine(input, output, redact, quality, OcrEnginePreference::Auto)
}

/// 对任意支持的图片文件执行离线识字及可选自动打码（允许显式指定 `auto` / `builtin` / `system` 引擎）
pub fn run_image_ocr_with_engine(
    input: &str,
    output: Option<&str>,
    redact: &RedactRules,
    quality: u8,
    engine_pref: OcrEnginePreference,
) -> Result<OcrReport, EngineError> {
    if std::fs::metadata(input).is_err() {
        return Err(EngineError::Message(format!("路径不存在: {input}")));
    }
    let mut pixels = super::decode_oriented_rgba(input)?;
    let (engine_name, lines, boxes) = recognize_rgba_with_engine(&pixels, engine_pref)?;
    let full_text = lines.join("\n");
    let line_count = lines.len();
    let char_count = full_text.chars().count();

    let mut redacted_count = 0usize;
    let mut committed_output: Option<String> = None;
    let matched_boxes = if redact.is_active() {
        select_matched_boxes(&boxes, redact)
    } else {
        Vec::new()
    };

    if redact.is_active() {
        for item in &matched_boxes {
            apply_mosaic_rect(&mut pixels, item.x, item.y, item.width, item.height, 0);
            redacted_count += 1;
        }
        if let Some(out_path) = output.filter(|s| !s.trim().is_empty()) {
            let out_ext = crate::contract::gopath::ext(out_path)
                .trim_start_matches('.')
                .to_ascii_lowercase();
            let fmt = if out_ext.is_empty() || out_ext == "txt" {
                "png".to_string()
            } else {
                super::codec::normalize_format(&out_ext)
            };
            let encoded =
                super::codec::encode_image_for_output(&pixels, &fmt, quality, Some(out_path), None)?;
            let staged = crate::office::staged::StagedOutput::new(out_path);
            std::fs::write(staged.temp_path(), &encoded)
                .map_err(|err| EngineError::Message(format!("写入打码图片失败: {err}")))?;
            staged.commit().map_err(EngineError::Message)?;
            committed_output = Some(out_path.to_string());
        }
    } else if let Some(out_path) = output.filter(|s| !s.trim().is_empty()) {
        let staged = crate::office::staged::StagedOutput::new(out_path);
        std::fs::write(staged.temp_path(), full_text.as_bytes())
            .map_err(|err| EngineError::Message(format!("写入 OCR 文本失败: {err}")))?;
        staged.commit().map_err(EngineError::Message)?;
        committed_output = Some(out_path.to_string());
    }

    Ok(OcrReport {
        input: input.to_string(),
        output: committed_output,
        engine: engine_name,
        text: full_text,
        line_count,
        char_count,
        redacted_count,
        boxes,
        matched_boxes,
    })
}

/// 按指定矩形区域清单执行纯 Rust 像素马赛克或高斯模糊打码（支持手动框选 + OCR 识别框混合导出）
pub fn run_image_redact(
    input: &str,
    output: &str,
    regions: &[RedactRegion],
    quality: u8,
) -> Result<RedactImageReport, EngineError> {
    if std::fs::metadata(input).is_err() {
        return Err(EngineError::Message(format!("路径不存在: {input}")));
    }
    if regions.is_empty() {
        return Err(EngineError::Message("至少需要指定一个打码区域（--box）".to_string()));
    }
    let mut pixels = super::decode_oriented_rgba(input)?;
    // 对所有 `solid:auto` 区域先基于未修改的原图采样外圈中位数底色，避免相邻遮罩互相污染采样
    let resolved_auto_colors: Vec<Option<[u8; 4]>> = regions
        .iter()
        .map(|region| {
            if region.mode == RedactMode::Solid && region.auto_color {
                Some(sample_perimeter_median_rgba(
                    &pixels,
                    region.x,
                    region.y,
                    region.width,
                    region.height,
                ))
            } else {
                None
            }
        })
        .collect();
    for (region, auto_rgba) in regions.iter().zip(resolved_auto_colors.into_iter()) {
        match region.mode {
            RedactMode::Mosaic => {
                apply_mosaic_rect(
                    &mut pixels,
                    region.x,
                    region.y,
                    region.width,
                    region.height,
                    region.strength,
                );
            }
            RedactMode::Blur => {
                apply_blur_rect(
                    &mut pixels,
                    region.x,
                    region.y,
                    region.width,
                    region.height,
                    region.strength,
                );
            }
            RedactMode::Solid => {
                let fill_rgba = auto_rgba.unwrap_or(region.color);
                apply_solid_rect(
                    &mut pixels,
                    region.x,
                    region.y,
                    region.width,
                    region.height,
                    fill_rgba,
                );
            }
        }
    }
    let out_ext = crate::contract::gopath::ext(output)
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let target_format = if out_ext.is_empty() {
        "png".to_string()
    } else {
        super::codec::normalize_format(&out_ext)
    };
    let encoded = super::codec::encode_image_for_output(
        &pixels,
        &target_format,
        quality,
        Some(output),
        None,
    )?;
    let staged = crate::office::staged::StagedOutput::new(output);
    std::fs::write(staged.temp_path(), &encoded)
        .map_err(|err| EngineError::Message(format!("写入打码图片失败: {err}")))?;
    staged.commit().map_err(EngineError::Message)?;
    let (width, height) = pixels.dimensions();
    Ok(RedactImageReport {
        input: input.to_string(),
        output: output.to_string(),
        format: target_format,
        width,
        height,
        region_count: regions.len(),
        size_bytes: i64::try_from(encoded.len()).unwrap_or(i64::MAX),
    })
}

/// 精选命中隐私规则的包围盒：全文字模式取行框；其余模式优先取更贴合的词框，词框未覆盖时回退行框
fn select_matched_boxes(boxes: &[OcrBox], rules: &RedactRules) -> Vec<OcrBox> {
    if rules.all_text {
        let line_boxes: Vec<OcrBox> = boxes.iter().filter(|item| item.is_line).cloned().collect();
        return if line_boxes.is_empty() {
            boxes.to_vec()
        } else {
            line_boxes
        };
    }
    let matched_words: Vec<OcrBox> = boxes
        .iter()
        .filter(|item| !item.is_line && matches_redact_rules(&item.text, rules))
        .cloned()
        .collect();
    let mut selected = matched_words.clone();
    for line_box in boxes.iter().filter(|item| item.is_line) {
        if !matches_redact_rules(&line_box.text, rules) {
            continue;
        }
        let already_covered = matched_words
            .iter()
            .any(|word| boxes_overlap(line_box, word));
        if !already_covered {
            selected.push(line_box.clone());
        }
    }
    selected
}

fn boxes_overlap(first: &OcrBox, second: &OcrBox) -> bool {
    let first_r = first.x.saturating_add(first.width);
    let first_b = first.y.saturating_add(first.height);
    let second_r = second.x.saturating_add(second.width);
    let second_b = second.y.saturating_add(second.height);
    first.x < second_r && second.x < first_r && first.y < second_b && second.y < first_b
}

/// 对内存中的 `RgbaImage` 直接运行离线 OCR（供图片与扫描版 PDF 共用，自动优选引擎）
pub(crate) fn recognize_rgba(
    pixels: &RgbaImage,
) -> Result<(&'static str, Vec<String>, Vec<OcrBox>), EngineError> {
    recognize_rgba_with_engine(pixels, OcrEnginePreference::Auto)
}

pub(crate) fn recognize_rgba_with_engine(
    pixels: &RgbaImage,
    pref: OcrEnginePreference,
) -> Result<(&'static str, Vec<String>, Vec<OcrBox>), EngineError> {
    let (width, height) = pixels.dimensions();
    if width == 0 || height == 0 {
        let name = match pref {
            OcrEnginePreference::Builtin => ocr_builtin::BUILTIN_OCR_ENGINE,
            OcrEnginePreference::System => system_engine_name(),
            OcrEnginePreference::Auto => {
                if ocr_builtin::is_embedded_available() {
                    ocr_builtin::BUILTIN_OCR_ENGINE
                } else {
                    system_engine_name()
                }
            }
        };
        return Ok((name, Vec::new(), Vec::new()));
    }

    match pref {
        OcrEnginePreference::Builtin => {
            let (lines, boxes) = ocr_builtin::recognize_rgba_builtin(pixels)?;
            Ok((ocr_builtin::BUILTIN_OCR_ENGINE, lines, boxes))
        }
        OcrEnginePreference::System => recognize_rgba_system(pixels),
        OcrEnginePreference::Auto => {
            if ocr_builtin::is_embedded_available() {
                match ocr_builtin::recognize_rgba_builtin(pixels) {
                    Ok((lines, boxes)) => Ok((ocr_builtin::BUILTIN_OCR_ENGINE, lines, boxes)),
                    Err(builtin_err) => recognize_rgba_system(pixels).map_err(|_| builtin_err),
                }
            } else {
                recognize_rgba_system(pixels)
            }
        }
    }
}

fn recognize_rgba_system(
    pixels: &RgbaImage,
) -> Result<(&'static str, Vec<String>, Vec<OcrBox>), EngineError> {
    let (width, height) = pixels.dimensions();
    // 先将观看态 RGBA8 写成一次性无损 PNG 喂给系统原生 OCR 组件，确保所有扩展格式与旋转方向坐标完全一致
    let temp_dir =
        crate::tools::make_temp_dir("", "zpack-ocr-").map_err(EngineError::Message)?;
    let _cleanup = crate::office::staged::RemoveTreeOnDrop::new(temp_dir.clone());
    let png_path = temp_dir.join("page.png");
    {
        let file = std::fs::File::create(&png_path)
            .map_err(|err| EngineError::Message(format!("创建临时 OCR 图像失败: {err}")))?;
        PngEncoder::new_with_quality(file, CompressionType::Fast, FilterType::Adaptive)
            .write_image(pixels.as_raw(), width, height, ExtendedColorType::Rgba8)
            .map_err(|err| EngineError::Message(format!("编码临时 OCR 图像失败: {err}")))?;
    }

    if cfg!(windows) {
        let (lines, boxes) = run_windows_winrt_ocr(&png_path)?;
        return Ok(("windows-winrt", lines, boxes));
    }
    if cfg!(target_os = "macos") {
        let (lines, boxes) = run_macos_vision_ocr(&png_path, width, height)?;
        return Ok(("macos-vision", lines, boxes));
    }
    let (lines, boxes) = run_linux_tesseract_ocr(&png_path)?;
    Ok(("tesseract", lines, boxes))
}

fn system_engine_name() -> &'static str {
    if cfg!(windows) {
        "windows-winrt"
    } else if cfg!(target_os = "macos") {
        "macos-vision"
    } else {
        "tesseract"
    }
}

fn run_windows_winrt_ocr(png_path: &Path) -> Result<(Vec<String>, Vec<OcrBox>), EngineError> {
    let escaped_path = png_path.to_string_lossy().replace('\'', "''");
    let ps_script = format!(
        r#"[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]
function Await-WinRT($op, $resultType) {{
  $netTask = $asTaskGeneric.MakeGenericMethod($resultType).Invoke($null, @($op))
  $netTask.Wait(-1) | Out-Null
  return $netTask.Result
}}
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType = WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics, ContentType = WindowsRuntime]
$null = [Windows.Graphics.Imaging.SoftwareBitmap, Windows.Graphics, ContentType = WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType = WindowsRuntime]
$null = [Windows.Media.Ocr.OcrResult, Windows.Foundation, ContentType = WindowsRuntime]
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) {{
  $langs = [Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages
  if ($langs.Count -eq 0) {{ Write-Error 'NO_OCR_LANG'; exit 2 }}
  $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($langs[0])
}}
$file = Await-WinRT ([Windows.Storage.StorageFile]::GetFileFromPathAsync('{escaped_path}')) ([Windows.Storage.StorageFile])
$stream = Await-WinRT ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
try {{
  $decoder = Await-WinRT ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
  $bitmap = Await-WinRT ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
  $res = Await-WinRT ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
  foreach ($line in $res.Lines) {{
    $minX = 999999.0; $minY = 999999.0; $maxX = 0.0; $maxY = 0.0
    foreach ($w in $line.Words) {{
      $r = $w.BoundingRect
      if ($r.X -lt $minX) {{ $minX = $r.X }}
      if ($r.Y -lt $minY) {{ $minY = $r.Y }}
      if (($r.X + $r.Width) -gt $maxX) {{ $maxX = $r.X + $r.Width }}
      if (($r.Y + $r.Height) -gt $maxY) {{ $maxY = $r.Y + $r.Height }}
      $wt = ($w.Text -replace "[\r\n\t]", " ").Trim()
      if ($wt.Length -gt 0) {{
        Write-Output ("WORD`t" + [int][Math]::Floor($r.X) + "`t" + [int][Math]::Floor($r.Y) + "`t" + [int][Math]::Ceiling($r.Width) + "`t" + [int][Math]::Ceiling($r.Height) + "`t" + $wt)
      }}
    }}
    $lt = ($line.Text -replace "[\r\n\t]", " ").Trim()
    if ($lt.Length -gt 0 -and $maxX -gt $minX) {{
      $lw = [int][Math]::Ceiling($maxX - $minX)
      $lh = [int][Math]::Ceiling($maxY - $minY)
      Write-Output ("LINE`t" + [int][Math]::Floor($minX) + "`t" + [int][Math]::Floor($minY) + "`t" + $lw + "`t" + $lh + "`t" + $lt)
    }}
  }}
}} finally {{
  $stream.Dispose()
}}"#
    );

    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps_script]);
    let out = crate::process::run(&mut cmd, "WinRT OCR", Some(OCR_TIMEOUT))
        .map_err(EngineError::Message)?;
    if out.exit_code != 0 {
        return Err(EngineError::Message(format!(
            "系统离线 OCR 执行失败: {}",
            out.last_line()
        )));
    }
    Ok(parse_ocr_tsv(&out.stdout_text()))
}

fn run_macos_vision_ocr(
    png_path: &Path,
    img_w: u32,
    img_h: u32,
) -> Result<(Vec<String>, Vec<OcrBox>), EngineError> {
    let escaped = png_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('\'', "\\'");
    let jxa = format!(
        r#"ObjC.import('Foundation');
ObjC.import('Vision');
const url = $.NSURL.fileURLWithPath('{escaped}');
const handler = $.VNImageRequestHandler.alloc.initWithURLOptions(url, $({{}}));
const req = $.VNRecognizeTextRequest.alloc.init;
req.recognitionLevel = 0;
req.usesLanguageCorrection = true;
req.recognitionLanguages = $(['zh-Hans', 'zh-Hant', 'en-US']);
const arr = $.NSArray.arrayWithObject(req);
const ok = handler.performRequestsError(arr, null);
if (ok) {{
  const results = req.results;
  const n = results.count;
  const out = [];
  for (let i = 0; i < n; i++) {{
    const obs = results.objectAtIndex(i);
    const cand = obs.topCandidates(1);
    if (cand.count === 0) continue;
    const txt = ObjC.unwrap(cand.objectAtIndex(0).string).replace(/[\r\n\t]/g, ' ').trim();
    if (!txt) continue;
    const bb = obs.boundingBox;
    const x = Math.max(0, Math.floor(bb.origin.x * {img_w}));
    const h = Math.max(1, Math.ceil(bb.size.height * {img_h}));
    const y = Math.max(0, Math.floor((1.0 - bb.origin.y - bb.size.height) * {img_h}));
    const w = Math.max(1, Math.ceil(bb.size.width * {img_w}));
    out.push('LINE\t' + x + '\t' + y + '\t' + w + '\t' + h + '\t' + txt);
  }}
  out.join('\n');
}}"#
    );
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args(["-l", "JavaScript", "-e", &jxa]);
    let out = crate::process::run(&mut cmd, "Apple Vision OCR", Some(OCR_TIMEOUT))
        .map_err(EngineError::Message)?;
    if out.exit_code != 0 {
        return Err(EngineError::Message(format!(
            "Apple Vision 离线识字失败: {}",
            out.last_line()
        )));
    }
    Ok(parse_ocr_tsv(&out.stdout_text()))
}

fn run_linux_tesseract_ocr(png_path: &Path) -> Result<(Vec<String>, Vec<OcrBox>), EngineError> {
    let Some(tess) = crate::office::process::find_on_path(&["tesseract"]) else {
        return Err(EngineError::Message(
            "当前 Linux 环境未安装 tesseract-ocr，无法执行离线识字".to_string(),
        ));
    };
    let mut cmd = Command::new(tess);
    cmd.arg(png_path).args(["stdout", "tsv"]);
    let out = crate::process::run(&mut cmd, "Tesseract OCR", Some(OCR_TIMEOUT))
        .map_err(EngineError::Message)?;
    if out.exit_code != 0 {
        return Err(EngineError::Message(format!(
            "Tesseract OCR 失败: {}",
            out.last_line()
        )));
    }
    let mut boxes = Vec::new();
    let mut lines = Vec::new();
    for row in out.stdout_text().lines().skip(1) {
        let cols: Vec<&str> = row.split('\t').collect();
        if cols.len() >= 12 {
            let text = cols[11].trim();
            if text.is_empty() {
                continue;
            }
            let x = cols[6].parse::<u32>().unwrap_or(0);
            let y = cols[7].parse::<u32>().unwrap_or(0);
            let w = cols[8].parse::<u32>().unwrap_or(1);
            let h = cols[9].parse::<u32>().unwrap_or(1);
            lines.push(text.to_string());
            boxes.push(OcrBox {
                text: text.to_string(),
                x,
                y,
                width: w,
                height: h,
                is_line: false,
            });
        }
    }
    Ok((lines, boxes))
}

fn parse_ocr_tsv(tsv: &str) -> (Vec<String>, Vec<OcrBox>) {
    let mut lines = Vec::new();
    let mut boxes = Vec::new();
    for raw_line in tsv.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(6, '\t');
        let (Some(kind), Some(xs), Some(ys), Some(ws), Some(hs), Some(txt)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let x = xs.parse::<u32>().unwrap_or(0);
        let y = ys.parse::<u32>().unwrap_or(0);
        let width = ws.parse::<u32>().unwrap_or(1).max(1);
        let height = hs.parse::<u32>().unwrap_or(1).max(1);
        let clean = txt.trim().to_string();
        if clean.is_empty() {
            continue;
        }
        if kind == "LINE" {
            // WinRT 会对汉字词间插空格（如 "测 试 文 本"），紧凑合并相邻纯汉字间隔提升可读性
            let compact = compact_cjk_spaces(&clean);
            lines.push(compact.clone());
            boxes.push(OcrBox {
                text: compact,
                x,
                y,
                width,
                height,
                is_line: true,
            });
        } else if kind == "WORD" {
            boxes.push(OcrBox {
                text: clean,
                x,
                y,
                width,
                height,
                is_line: false,
            });
        }
    }
    (lines, boxes)
}

fn compact_cjk_spaces(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    for idx in 0..chars.len() {
        let ch = chars[idx];
        if ch == ' '
            && idx > 0
            && idx + 1 < chars.len()
            && is_cjk_char(chars[idx - 1])
            && is_cjk_char(chars[idx + 1])
        {
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_cjk_char(ch: char) -> bool {
    let code = ch as u32;
    (0x4E00..=0x9FFF).contains(&code)
        || (0x3400..=0x4DBF).contains(&code)
        || (0x3000..=0x303F).contains(&code)
        || (0xFF00..=0xFFEF).contains(&code)
}

pub(crate) fn matches_redact_rules(text: &str, rules: &RedactRules) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if rules.all_text {
        return true;
    }
    let lower = trimmed.to_lowercase();
    for kw in &rules.keywords {
        if !kw.is_empty() && lower.contains(kw) {
            return true;
        }
    }
    if rules.email && looks_like_email(trimmed) {
        return true;
    }
    // 提取去除空格与连字符后的连续数字串用于号码判定
    let normalized_digits: String = trimmed
        .chars()
        .filter(|ch| !matches!(ch, ' ' | '-' | '_'))
        .collect();
    if rules.phone && contains_mobile_pattern(&normalized_digits) {
        return true;
    }
    if rules.long_digits && contains_long_digit_run(&normalized_digits, 15) {
        return true;
    }
    false
}

fn looks_like_email(text: &str) -> bool {
    for token in text.split_whitespace() {
        if let Some((local, domain)) = token.split_once('@')
            && !local.is_empty()
            && domain.contains('.')
            && domain.len() >= 3
        {
            return true;
        }
    }
    false
}

fn contains_mobile_pattern(compact: &str) -> bool {
    let bytes = compact.as_bytes();
    if bytes.len() < 11 {
        return false;
    }
    for start in 0..=(bytes.len() - 11) {
        let win = &bytes[start..start + 11];
        let prev_is_digit = start > 0 && bytes[start - 1].is_ascii_digit();
        let next_is_digit = start + 11 < bytes.len() && bytes[start + 11].is_ascii_digit();
        if !prev_is_digit
            && !next_is_digit
            && win[0] == b'1'
            && (b'3'..=b'9').contains(&win[1])
            && win[2..].iter().all(u8::is_ascii_digit)
        {
            return true;
        }
    }
    false
}

fn contains_long_digit_run(compact: &str, min_len: usize) -> bool {
    let mut run = 0usize;
    for ch in compact.chars() {
        if ch.is_ascii_digit() || (run >= 17 && matches!(ch, 'X' | 'x')) {
            run += 1;
            if run >= min_len {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn apply_mosaic_rect(
    img: &mut RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    custom_cell: u32,
) {
    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 || rw == 0 || rh == 0 {
        return;
    }
    let pad = if custom_cell > 0 { 0u32 } else { 3u32 };
    let x0 = rx.saturating_sub(pad).min(img_w - 1);
    let y0 = ry.saturating_sub(pad).min(img_h - 1);
    let x1 = rx.saturating_add(rw).saturating_add(pad).min(img_w);
    let y1 = ry.saturating_add(rh).saturating_add(pad).min(img_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let cell = if custom_cell > 0 {
        custom_cell.clamp(4, 160)
    } else {
        ((rw.min(rh)) / 3).clamp(8, 24)
    };

    let mut by = y0;
    while by < y1 {
        let bh = (by + cell).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bw = (bx + cell).min(x1);
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut sum_a = 0u64;
            let mut count = 0u64;
            for py in by..bh {
                for px in bx..bw {
                    let p = img.get_pixel(px, py).0;
                    sum_r += u64::from(p[0]);
                    sum_g += u64::from(p[1]);
                    sum_b += u64::from(p[2]);
                    sum_a += u64::from(p[3]);
                    count += 1;
                }
            }
            if let (Some(avg_r), Some(avg_g), Some(avg_b), Some(avg_a)) = (
                sum_r.checked_div(count),
                sum_g.checked_div(count),
                sum_b.checked_div(count),
                sum_a.checked_div(count),
            ) {
                let avg = Rgba([avg_r as u8, avg_g as u8, avg_b as u8, avg_a as u8]);
                for py in by..bh {
                    for px in bx..bw {
                        img.put_pixel(px, py, avg);
                    }
                }
            }
            bx += cell;
        }
        by += cell;
    }
}

fn apply_blur_rect(
    img: &mut RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    custom_sigma: u32,
) {
    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 || rw == 0 || rh == 0 {
        return;
    }
    let x0 = rx.min(img_w - 1);
    let y0 = ry.min(img_h - 1);
    let x1 = rx.saturating_add(rw).min(img_w);
    let y1 = ry.saturating_add(rh).min(img_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let sigma = if custom_sigma > 0 {
        (custom_sigma.clamp(1, 100)) as f32
    } else {
        16.0
    };
    let margin = (sigma * 2.0).ceil() as u32;
    let pad_x0 = x0.saturating_sub(margin);
    let pad_y0 = y0.saturating_sub(margin);
    let pad_x1 = x1.saturating_add(margin).min(img_w);
    let pad_y1 = y1.saturating_add(margin).min(img_h);
    let sub = imageops::crop_imm(img, pad_x0, pad_y0, pad_x1 - pad_x0, pad_y1 - pad_y0).to_image();
    let (sub_w, sub_h) = sub.dimensions();
    // 大半径（> 24px）且局部区域较大时先 2x 下采样再高斯模糊并平滑放大，观感等价而速度提升 ~8x
    let blurred = if sigma > 24.0 && sub_w >= 64 && sub_h >= 64 {
        let down_w = (sub_w / 2).max(1);
        let down_h = (sub_h / 2).max(1);
        let small = imageops::resize(&sub, down_w, down_h, imageops::FilterType::Triangle);
        let small_blurred = imageops::blur(&small, sigma / 2.0);
        imageops::resize(&small_blurred, sub_w, sub_h, imageops::FilterType::Triangle)
    } else {
        imageops::blur(&sub, sigma)
    };
    let off_x = x0 - pad_x0;
    let off_y = y0 - pad_y0;
    for py in y0..y1 {
        for px in x0..x1 {
            let pixel = *blurred.get_pixel(px - x0 + off_x, py - y0 + off_y);
            img.put_pixel(px, py, pixel);
        }
    }
}

/// 采样遮盖框外圈 2px 像素的各通道中位数作为鲁棒底色（抗文字笔画/细边框/JPG 压缩杂色干扰）；
/// 若选框贴满整张图没有外圈，则退化为采样框内最外 1px 边环。
fn sample_perimeter_median_rgba(
    img: &RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
) -> [u8; 4] {
    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 || rw == 0 || rh == 0 {
        return DEFAULT_SOLID_RGBA;
    }
    let x0 = rx.min(img_w - 1);
    let y0 = ry.min(img_h - 1);
    let x1 = rx.saturating_add(rw).min(img_w);
    let y1 = ry.saturating_add(rh).min(img_h);
    if x1 <= x0 || y1 <= y0 {
        return DEFAULT_SOLID_RGBA;
    }

    let mut reds = Vec::new();
    let mut greens = Vec::new();
    let mut blues = Vec::new();
    let mut alphas = Vec::new();

    let ring_thickness: u32 = 2;
    let outer_x0 = x0.saturating_sub(ring_thickness);
    let outer_y0 = y0.saturating_sub(ring_thickness);
    let outer_x1 = x1.saturating_add(ring_thickness).min(img_w);
    let outer_y1 = y1.saturating_add(ring_thickness).min(img_h);

    {
        let mut push_pixel = |px: u32, py: u32| {
            let p = img.get_pixel(px, py).0;
            reds.push(p[0]);
            greens.push(p[1]);
            blues.push(p[2]);
            alphas.push(p[3]);
        };
        // 上外圈与下外圈
        for py in outer_y0..y0 {
            for px in outer_x0..outer_x1 {
                push_pixel(px, py);
            }
        }
        for py in y1..outer_y1 {
            for px in outer_x0..outer_x1 {
                push_pixel(px, py);
            }
        }
        // 左外圈与右外圈（不含已采的上下角）
        for py in y0..y1 {
            for px in outer_x0..x0 {
                push_pixel(px, py);
            }
            for px in x1..outer_x1 {
                push_pixel(px, py);
            }
        }
    }

    // 选框占满整张图无外圈时退化采内框边环
    if reds.is_empty() {
        let mut push_pixel = |px: u32, py: u32| {
            let p = img.get_pixel(px, py).0;
            reds.push(p[0]);
            greens.push(p[1]);
            blues.push(p[2]);
            alphas.push(p[3]);
        };
        for px in x0..x1 {
            push_pixel(px, y0);
            if y1 - 1 > y0 {
                push_pixel(px, y1 - 1);
            }
        }
        for py in (y0 + 1)..y1.saturating_sub(1) {
            push_pixel(x0, py);
            if x1 - 1 > x0 {
                push_pixel(x1 - 1, py);
            }
        }
    }

    if reds.is_empty() {
        return DEFAULT_SOLID_RGBA;
    }
    let median = |vals: &mut [u8]| -> u8 {
        let mid = vals.len() / 2;
        vals.select_nth_unstable(mid);
        vals[mid]
    };
    [
        median(&mut reds),
        median(&mut greens),
        median(&mut blues),
        median(&mut alphas),
    ]
}

fn apply_solid_rect(
    img: &mut RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    rgba: [u8; 4],
) {
    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 || rw == 0 || rh == 0 {
        return;
    }
    let x0 = rx.min(img_w - 1);
    let y0 = ry.min(img_h - 1);
    let x1 = rx.saturating_add(rw).min(img_w);
    let y1 = ry.saturating_add(rh).min(img_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let alpha = u16::from(rgba[3]);
    let solid = Rgba(rgba);
    for py in y0..y1 {
        for px in x0..x1 {
            if alpha == 255 {
                img.put_pixel(px, py, solid);
            } else if alpha > 0 {
                let dst = img.get_pixel(px, py).0;
                let inv = 255 - alpha;
                let blend = |s: u8, d: u8| -> u8 {
                    ((u16::from(s) * alpha + u16::from(d) * inv) / 255) as u8
                };
                img.put_pixel(
                    px,
                    py,
                    Rgba([
                        blend(rgba[0], dst[0]),
                        blend(rgba[1], dst[1]),
                        blend(rgba[2], dst[2]),
                        255,
                    ]),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_redact_patterns_and_compacts_cjk() {
        let rules = RedactRules::parse_spec("phone,email,digits,secret");
        assert!(matches_redact_rules("联系 138-1234-5678", &rules));
        assert!(matches_redact_rules("邮箱 user@example.com", &rules));
        assert!(matches_redact_rules("单号 6222021234567890123", &rules));
        assert!(matches_redact_rules("Project Secret Key", &rules));
        assert!(!matches_redact_rules("普通商品说明 2026", &rules));
        assert_eq!(compact_cjk_spaces("电 子 凭 证 2026"), "电子凭证 2026");

        let mut canvas = RgbaImage::from_pixel(40, 20, Rgba([250, 250, 250, 255]));
        canvas.put_pixel(10, 10, Rgba([10, 10, 10, 255]));
        apply_mosaic_rect(&mut canvas, 8, 8, 12, 8, 0);
        assert!(canvas.get_pixel(10, 10)[0] > 10);

        let mut blur_canvas = RgbaImage::from_pixel(40, 20, Rgba([240, 240, 240, 255]));
        blur_canvas.put_pixel(12, 10, Rgba([10, 10, 10, 255]));
        apply_blur_rect(&mut blur_canvas, 8, 6, 12, 10, 4);
        assert!(blur_canvas.get_pixel(12, 10)[0] > 10);

        let parsed_mosaic = RedactRegion::parse_spec("10,20,100,40:mosaic:16").unwrap();
        assert_eq!(parsed_mosaic.mode, RedactMode::Mosaic);
        assert_eq!(parsed_mosaic.strength, 16);
        let parsed_blur = RedactRegion::parse_spec("5,6,30,40:blur:80").unwrap();
        assert_eq!(parsed_blur.mode, RedactMode::Blur);
        assert_eq!(parsed_blur.strength, 80);
        let parsed_solid = RedactRegion::parse_spec("1,2,20,10:solid:#1E293B").unwrap();
        assert_eq!(parsed_solid.mode, RedactMode::Solid);
        assert!(!parsed_solid.auto_color);
        assert_eq!(parsed_solid.color, [0x1E, 0x29, 0x3B, 0xFF]);
        apply_solid_rect(&mut blur_canvas, 2, 2, 10, 6, parsed_solid.color);
        assert_eq!(blur_canvas.get_pixel(5, 4).0, [0x1E, 0x29, 0x3B, 0xFF]);

        let parsed_auto = RedactRegion::parse_spec("8,6,12,8:solid:auto").unwrap();
        assert_eq!(parsed_auto.mode, RedactMode::Solid);
        assert!(parsed_auto.auto_color);
        let mut auto_img = RgbaImage::from_pixel(32, 24, Rgba([0xF8, 0xFA, 0xFC, 255]));
        // 框内放深色字像素，外圈角落放一颗噪点，验证中位数仍准确还原底色
        auto_img.put_pixel(12, 10, Rgba([0x10, 0x10, 0x10, 255]));
        auto_img.put_pixel(7, 5, Rgba([0x00, 0x00, 0x00, 255]));
        let bg = sample_perimeter_median_rgba(&auto_img, 8, 6, 12, 8);
        assert_eq!(bg, [0xF8, 0xFA, 0xFC, 255]);

        assert!(RedactRegion::parse_spec("0,0,0,10:mosaic").is_err());
        assert!(RedactRegion::parse_spec("0,0,10,10:solid:notacolor").is_err());
        assert!(RedactRegion::parse_spec("0,0,10,10:unknown").is_err());

        assert_eq!(OcrEnginePreference::parse("auto"), Some(OcrEnginePreference::Auto));
        assert_eq!(OcrEnginePreference::parse("builtin"), Some(OcrEnginePreference::Builtin));
        assert_eq!(OcrEnginePreference::parse("ppocrv5"), Some(OcrEnginePreference::Builtin));
        assert_eq!(OcrEnginePreference::parse("system"), Some(OcrEnginePreference::System));
        assert_eq!(OcrEnginePreference::parse("unknown"), None);
    }

    #[cfg(has_embedded_ocr)]
    #[test]
    fn embedded_ppocrv5_initializes_from_memory_and_handles_blank_image() {
        let detect = detect_ocr();
        assert!(detect.available);
        assert!(detect.builtin_available);
        assert_eq!(detect.builtin_model, ocr_builtin::BUILTIN_OCR_MODEL);

        let blank = RgbaImage::from_pixel(160, 64, Rgba([255, 255, 255, 255]));
        let (engine_name, lines, boxes) =
            recognize_rgba_with_engine(&blank, OcrEnginePreference::Builtin).unwrap();
        assert_eq!(engine_name, ocr_builtin::BUILTIN_OCR_ENGINE);
        assert!(lines.is_empty());
        assert!(boxes.is_empty());
    }
}
