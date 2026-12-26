//! 目标体积压缩：JPEG 的质量与缩放二分搜索，四档策略。
//!
//! 只有 JPEG 有质量维度（WebP 这里只写无损；PNG / GIF / BMP / TIFF 天生无损）——质量与体积单调相关，
//! 二分七次以内收敛到「不超目标的最高质量」。四档（2026-11-22 用户扩档）：
//!
//! - `size` / `size-first`（缺省）——先缩尺寸：质量钉 q=90 二分缩放；最小缩放仍装不下
//!   → 最低缩放下全量程降质兜底（画质降级告知）
//! - `size-only`——只缩尺寸：质量钉 q=90 绝不降质，只二分缩放；缩到 5% 仍装不下 → 报错
//! - `quality` / `quality-first`——先降画质：全尺寸质量二分到 q≥50 直接用；不够再
//!   q=50 缩放、回拉质量；仍不行 → 最低缩放下全量程二分（降级告知）
//! - `quality-only`——只降画质：分辨率绝不缩小，全尺寸质量一路二分到 q1；仍装不下 → 报错
//!
//! 源文件已不超目标时直接拷贝（零画质损失）。

use image::RgbaImage;

use crate::archive::EngineError;
use crate::contract::gopath;

use super::ImageResult;
use super::codec::{self, normalize_format};
use super::geometry;

/// 质量二分的下限（q=1 仍超目标 = 物理不可达）
const TARGET_QUALITY_FLOOR: i64 = 1;

/// 质量二分的上限
const TARGET_QUALITY_CEILING: i64 = 100;

/// 智能策略的画质下限（JPEG q<50 视觉明显劣化——大图压小体积时纯降质会变马赛克，
/// 宁可缩尺寸也保画质）
const SMART_QUALITY_FLOOR: i64 = 50;

/// 缩放二分的最小百分比（再小连缩放都救不了）
const SMART_MIN_SCALE_PERCENT: i64 = 5;

/// 缩放二分的最大百分比
const SMART_MAX_SCALE_PERCENT: i64 = 100;

/// size 优先模式的质量（视觉无损档，靠像素数换体积）
const SIZE_PRIORITY_QUALITY: i64 = 90;

/// 目标体积文件的权限位（Go `os.WriteFile` 给的 0644）
const TARGET_FILE_MODE: u32 = 0o644;

/// 一次二分搜索的收获：命中的质量（或缩放百分比）与产物；`None` = 全量程都装不下
type SearchHit<T> = Option<(i64, T)>;

/// 四档优先级（`--priority` 的值；`size` / `quality` 是 `size-first` / `quality-first` 的旧名）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    SizeFirst,
    SizeOnly,
    QualityFirst,
    QualityOnly,
}

impl Priority {
    /// 认得的全部取值（校验文案里的顺序）
    pub const NAMES: [&str; 6] = [
        "size",
        "size-first",
        "size-only",
        "quality",
        "quality-first",
        "quality-only",
    ];

    /// 按取值解析
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "size" | "size-first" => Some(Priority::SizeFirst),
            "size-only" => Some(Priority::SizeOnly),
            "quality" | "quality-first" => Some(Priority::QualityFirst),
            "quality-only" => Some(Priority::QualityOnly),
            _ => None,
        }
    }
}

/// 落盘前定下的几件事
struct Landing {
    quality: i64,
    strategy: &'static str,
    scale_percent: i64,
    degraded: bool,
}

/// 目标体积压缩（保持源文件格式；仅 JPEG 与 FFmpeg 可用时的有损 WebP）。
pub(crate) fn compress_target_size(
    input: &str,
    output: &str,
    target_bytes: i64,
    priority: Priority,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    compress_target_size_with_exif(input, output, target_bytes, priority, false, logf)
}

/// 目标体积压缩（保持源文件格式，可选保留 JPEG EXIF）。
pub(crate) fn compress_target_size_with_exif(
    input: &str,
    output: &str,
    target_bytes: i64,
    priority: Priority,
    keep_exif: bool,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    run_target_size(input, output, None, target_bytes, priority, keep_exif, logf)
}

/// 单步格式转换并按目标体积压缩（如 PNG / PSD / TIFF / HEIC → JPG / 有损 WebP，零中间 JPEG 二次劣化）。
pub(crate) fn convert_target_size_with_exif(
    input: &str,
    output: &str,
    target_bytes: i64,
    priority: Priority,
    keep_exif: bool,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    let out_ext = normalize_format(gopath::ext(output).trim_start_matches('.'));
    run_target_size(
        input,
        output,
        Some(out_ext.as_str()),
        target_bytes,
        priority,
        keep_exif,
        logf,
    )
}

fn run_target_size(
    input: &str,
    output: &str,
    target_format_override: Option<&str>,
    target_bytes: i64,
    priority: Priority,
    keep_exif: bool,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    let decoded = codec::read_oriented(input)?;
    let source_format = normalize_format(decoded.format);
    let output_format = match target_format_override {
        Some(explicit) if !explicit.is_empty() => explicit.to_string(),
        _ => source_format.clone(),
    };
    let webp_lossy_ready = output_format == "webp" && super::libav::ffmpeg_available();
    if output_format != "jpg" && !webp_lossy_ready {
        let reason = if target_format_override.is_none() && super::libav::handles(input) {
            format!("{} 图片不重编码（没有可写的编码器）", decoded.format)
        } else {
            format!(
                "{} 无质量维度（png / gif / bmp / tiff 都是无损编码，有损 WebP 需 FFmpeg）",
                if target_format_override.is_some() {
                    output_format.as_str()
                } else {
                    decoded.format
                }
            )
        };
        return Err(EngineError::Message(format!(
            "{reason}——目标体积请先转 jpg（image convert）或缩尺寸（image resize）"
        )));
    }
    let input_size = file_size(input)?;
    let exif_payload = (keep_exif && output_format == "jpg")
        .then(|| super::exif::extract_normalized_jpeg_exif(input))
        .flatten();
    let plan = TargetPlan {
        input,
        output,
        target_bytes,
        source_format: decoded.format,
        target_format: &output_format,
        input_size,
        pixels: &decoded.pixels,
        exif_payload: exif_payload.as_deref(),
        logf,
    };
    // 源已达标且同格式：直拷贝（零画质损失）
    if input_size <= target_bytes && source_format == output_format {
        let source_bytes = gopath::read_file(input)?;
        codec::write_file(output, &source_bytes, TARGET_FILE_MODE)?;
        let (width, height) = decoded.pixels.dimensions();
        return Ok(ImageResult::new(
            input,
            output,
            decoded.format,
            &output_format,
            (width, height),
            (input_size, byte_count(&source_bytes)),
        )
        .with_target_fields(0, true));
    }
    match priority {
        Priority::SizeFirst => plan.compress_size_first(),
        Priority::SizeOnly => plan.compress_size_only(),
        Priority::QualityFirst => plan.compress_quality_first(),
        Priority::QualityOnly => plan.compress_quality_only(),
    }
}

/// 一次目标体积压缩的输入
struct TargetPlan<'a> {
    input: &'a str,
    output: &'a str,
    target_bytes: i64,
    source_format: &'a str,
    target_format: &'a str,
    input_size: i64,
    pixels: &'a RgbaImage,
    exif_payload: Option<&'a [u8]>,
    logf: &'a dyn Fn(String),
}

impl TargetPlan<'_> {
    fn encode(&self, pixels: &RgbaImage, quality: i64) -> Result<Vec<u8>, EngineError> {
        codec::encode_image_for_output(
            pixels,
            self.target_format,
            quality_byte(quality),
            Some(self.output),
            self.exif_payload,
        )
    }

    /// ≤ 目标的最高质量；`None` = q=1 仍超出
    fn search_quality(&self, pixels: &RgbaImage) -> Result<SearchHit<Vec<u8>>, EngineError> {
        let mut best: SearchHit<Vec<u8>> = None;
        let mut low = TARGET_QUALITY_FLOOR;
        let mut high = if self.target_format == "webp" {
            99
        } else {
            TARGET_QUALITY_CEILING
        };
        while low <= high {
            let mid = low + (high - low) / 2;
            let encoded = self.encode(pixels, mid)?;
            if byte_count(&encoded) <= self.target_bytes {
                best = Some((mid, encoded));
                low = mid + 1;
            } else {
                high = mid - 1;
            }
        }
        Ok(best)
    }

    /// 质量钉死时 ≤ 目标的最大缩放百分比（每次都从原图缩放——不累积重复采样）；`None` = 缩到 5% 仍超出
    fn search_scale(&self, quality: i64) -> Result<SearchHit<(RgbaImage, Vec<u8>)>, EngineError> {
        let mut best: SearchHit<(RgbaImage, Vec<u8>)> = None;
        let mut low = SMART_MIN_SCALE_PERCENT;
        let mut high = SMART_MAX_SCALE_PERCENT;
        while low <= high {
            let mid = low + (high - low) / 2;
            let scaled = geometry::scale_percent(self.pixels, mid)?;
            let encoded = self.encode(&scaled, quality)?;
            if byte_count(&encoded) <= self.target_bytes {
                best = Some((mid, (scaled, encoded)));
                low = mid + 1;
            } else {
                high = mid - 1;
            }
        }
        Ok(best)
    }

    fn compress_size_first(&self) -> Result<ImageResult, EngineError> {
        (self.logf)(format!(
            "size 优先：质量钉 q={SIZE_PRIORITY_QUALITY}，缩尺寸换体积"
        ));
        let Some((scale_percent, (scaled, encoded))) =
            self.search_scale(SIZE_PRIORITY_QUALITY)?
        else {
            return self.last_resort(SIZE_PRIORITY_QUALITY);
        };
        self.finish(
            &scaled,
            encoded,
            Landing {
                quality: SIZE_PRIORITY_QUALITY,
                strategy: "size-first",
                scale_percent,
                degraded: false,
            },
        )
    }

    fn compress_size_only(&self) -> Result<ImageResult, EngineError> {
        (self.logf)(format!(
            "size-only：质量钉 q={SIZE_PRIORITY_QUALITY} 只缩尺寸，绝不降画质"
        ));
        let Some((scale_percent, (scaled, encoded))) =
            self.search_scale(SIZE_PRIORITY_QUALITY)?
        else {
            return Err(EngineError::Message(format!(
                "缩至 {SMART_MIN_SCALE_PERCENT}% @q{SIZE_PRIORITY_QUALITY} 仍超出目标 {} 字节——「只缩尺寸」不降画质：放宽目标体积或改用「先缩尺寸」",
                self.target_bytes
            )));
        };
        self.finish(
            &scaled,
            encoded,
            Landing {
                quality: SIZE_PRIORITY_QUALITY,
                strategy: "size-first",
                scale_percent,
                degraded: false,
            },
        )
    }

    fn compress_quality_only(&self) -> Result<ImageResult, EngineError> {
        (self.logf)(format!(
            "quality-only：分辨率保持原样，画质一路二分到 q{TARGET_QUALITY_FLOOR}"
        ));
        let Some((quality, encoded)) = self.search_quality(self.pixels)? else {
            return Err(EngineError::Message(format!(
                "全尺寸 q={TARGET_QUALITY_FLOOR} 仍超出目标 {} 字节——「只降画质」不缩尺寸：放宽目标体积或改用「先降画质」",
                self.target_bytes
            )));
        };
        self.finish(
            self.pixels,
            encoded,
            Landing {
                quality,
                strategy: "quality-only",
                scale_percent: SMART_MAX_SCALE_PERCENT,
                degraded: quality < SMART_QUALITY_FLOOR,
            },
        )
    }

    fn compress_quality_first(&self) -> Result<ImageResult, EngineError> {
        // ① 全尺寸质量二分
        let full_res = self.search_quality(self.pixels)?;
        let full_res_quality = full_res.as_ref().map_or(-1, |(quality, _)| *quality);
        if let Some((quality, encoded)) = full_res
            && quality >= SMART_QUALITY_FLOOR
        {
            return self.finish(
                self.pixels,
                encoded,
                Landing {
                    quality,
                    strategy: "quality-only",
                    scale_percent: SMART_MAX_SCALE_PERCENT,
                    degraded: false,
                },
            );
        }
        // ② 像素过多是主因：q=50 下二分缩放
        (self.logf)(format!(
            "全尺寸最高只到 q={full_res_quality}（<{SMART_QUALITY_FLOOR} 画质下限）——缩尺寸优先保画质"
        ));
        let Some((scale_percent, (scaled, floor_encoded))) =
            self.search_scale(SMART_QUALITY_FLOOR)?
        else {
            return self.last_resort(SMART_QUALITY_FLOOR);
        };
        // ③ 缩放定位后回拉质量（同尺寸下最高 q；不足下限时钉回 q=50——这一档缩放下必装得下）
        let (quality, encoded) = match self.search_quality(&scaled)? {
            Some((quality, encoded)) if quality >= SMART_QUALITY_FLOOR => (quality, encoded),
            _ => (SMART_QUALITY_FLOOR, floor_encoded),
        };
        self.finish(
            &scaled,
            encoded,
            Landing {
                quality,
                strategy: "scale-then-quality",
                scale_percent,
                degraded: false,
            },
        )
    }

    /// 最小缩放 @`quality` 仍装不下：最小缩放下全量程二分（画质降级告知）
    fn last_resort(&self, quality: i64) -> Result<ImageResult, EngineError> {
        (self.logf)(format!(
            "缩至 {SMART_MIN_SCALE_PERCENT}% @q{quality} 仍超目标——画质降级全量程二分"
        ));
        let smallest = geometry::scale_percent(self.pixels, SMART_MIN_SCALE_PERCENT)?;
        let Some((min_quality, encoded)) = self.search_quality(&smallest)? else {
            return Err(EngineError::Message(format!(
                "缩至 {SMART_MIN_SCALE_PERCENT}% 且 q={TARGET_QUALITY_FLOOR} 仍超出目标 {} 字节——物理不可达：裁剪内容或接受更大体积",
                self.target_bytes
            )));
        };
        self.finish(
            &smallest,
            encoded,
            Landing {
                quality: min_quality,
                strategy: "last-resort",
                scale_percent: SMART_MIN_SCALE_PERCENT,
                degraded: true,
            },
        )
    }

    /// 落盘 + 结果组装
    fn finish(
        &self,
        pixels: &RgbaImage,
        encoded: Vec<u8>,
        landing: Landing,
    ) -> Result<ImageResult, EngineError> {
        codec::write_file(self.output, &encoded, TARGET_FILE_MODE)?;
        let (width, height) = pixels.dimensions();
        let mut result = ImageResult::new(
            self.input,
            self.output,
            self.source_format,
            self.target_format,
            (width, height),
            (self.input_size, byte_count(&encoded)),
        );
        result.quality = landing.quality;
        result.strategy = Some(landing.strategy.to_string());
        result.scale_percent = landing.scale_percent;
        result.quality_degraded = landing.degraded;
        Ok(result)
    }
}

fn quality_byte(quality: i64) -> u8 {
    u8::try_from(quality).unwrap_or(u8::MAX)
}

fn byte_count(bytes: &[u8]) -> i64 {
    i64::try_from(bytes.len()).unwrap_or(i64::MAX)
}

fn file_size(path: &str) -> Result<i64, EngineError> {
    let metadata = std::fs::metadata(path)
        .map_err(|stat_err| EngineError::Message(gopath::go_path_error("stat", path, &stat_err)))?;
    byte_count_of_len(metadata.len())
}

fn byte_count_of_len(len: u64) -> Result<i64, EngineError> {
    i64::try_from(len).map_err(|_| EngineError::Message("文件过大".to_string()))
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgba, RgbaImage};

    use super::*;

    /// 测试文件的落点（系统临时目录）
    fn scratch_path(name: &str) -> String {
        std::env::temp_dir()
            .join(format!("zpack-image-target-{}-{name}", std::process::id()))
            .to_string_lossy()
            .into_owned()
    }

    /// 一张 400×400 的噪点图写成质量 98 的 JPEG（体积大、可压）；返回字节数
    fn write_noisy_source(path: &str) -> usize {
        let mut state = 0x1234_5678u32;
        let pixels: RgbaImage = ImageBuffer::from_fn(400, 400, |_, _| {
            // 线性同余伪随机：每个测试的噪点都一样
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Rgba([
                (state >> 24) as u8,
                (state >> 16) as u8,
                (state >> 8) as u8,
                255,
            ])
        });
        let encoded = codec::encode_image(&pixels, "jpg", 98).unwrap();
        std::fs::write(path, &encoded).unwrap();
        encoded.len()
    }

    fn silent(_message: String) {}

    /// 四档策略的产物都不超目标，且都报出质量与策略
    #[test]
    fn four_priorities_hit_the_target() {
        let source = scratch_path("four-source.jpg");
        let source_len = write_noisy_source(&source);
        let target = source_len as i64 / 3;
        for priority in [
            Priority::SizeFirst,
            Priority::SizeOnly,
            Priority::QualityFirst,
            Priority::QualityOnly,
        ] {
            let output = scratch_path(&format!("out-{:?}.jpg", priority));
            let result = compress_target_size(&source, &output, target, priority, &silent).unwrap();
            assert!(result.output_size <= target, "{priority:?}");
            assert!(byte_count(&std::fs::read(&output).unwrap()) <= target);
            assert!(result.quality > 0, "{priority:?}");
            assert!(result.strategy.is_some());
            assert_eq!(result.target_format, "jpg");
            assert!(result.scale_percent >= SMART_MIN_SCALE_PERCENT);
            assert!(!result.quality_degraded, "这个目标不紧，不该降级");
            let _ = std::fs::remove_file(&output);
        }
        let _ = std::fs::remove_file(&source);
    }

    /// 缺省策略质量钉 90 并缩了尺寸；只缩尺寸不降质；只降画质分辨率不动
    #[test]
    fn priorities_keep_their_promises() {
        let source = scratch_path("promises-source.jpg");
        let source_len = write_noisy_source(&source);
        let target = source_len as i64 / 4;

        let output = scratch_path("size-first.jpg");
        let result =
            compress_target_size(&source, &output, target, Priority::SizeFirst, &silent).unwrap();
        assert_eq!(result.quality, SIZE_PRIORITY_QUALITY);
        assert_eq!(result.strategy.as_deref(), Some("size-first"));
        assert!(result.width < 400, "缩了尺寸");
        let _ = std::fs::remove_file(&output);

        let output = scratch_path("size-only.jpg");
        let result =
            compress_target_size(&source, &output, target, Priority::SizeOnly, &silent).unwrap();
        assert_eq!(result.quality, SIZE_PRIORITY_QUALITY);
        let _ = std::fs::remove_file(&output);

        let output = scratch_path("quality-only.jpg");
        let result =
            compress_target_size(&source, &output, target, Priority::QualityOnly, &silent).unwrap();
        assert_eq!((result.width, result.height), (400, 400));
        assert_eq!(result.scale_percent, 100);
        let _ = std::fs::remove_file(&output);
        let _ = std::fs::remove_file(&source);
    }

    /// 源已达标原样拷贝；极小目标走 last-resort 并标降级；装不下时四档各报各的引导
    #[test]
    fn already_fit_last_resort_and_unreachable() {
        let source = scratch_path("last-source.jpg");
        let source_len = write_noisy_source(&source);
        let output = scratch_path("fit.jpg");
        let result = compress_target_size(
            &source,
            &output,
            source_len as i64 + 1,
            Priority::SizeFirst,
            &silent,
        )
        .unwrap();
        assert!(result.already_fit);
        assert_eq!(result.quality, 0);
        assert_eq!(
            std::fs::read(&output).unwrap(),
            std::fs::read(&source).unwrap()
        );

        // 目标卡在「5% 缩放 @q90 装不下、降质才装得下」：走 last-resort 并标降级
        let pixels = codec::read_oriented(&source).unwrap().pixels;
        let smallest = geometry::scale_percent(&pixels, SMART_MIN_SCALE_PERCENT).unwrap();
        let floor_bytes =
            codec::encode_image(&smallest, "jpg", quality_byte(SIZE_PRIORITY_QUALITY))
                .unwrap()
                .len()
                - 1;
        let target = i64::try_from(floor_bytes).unwrap();
        let result =
            compress_target_size(&source, &output, target, Priority::SizeFirst, &silent).unwrap();
        assert_eq!(result.strategy.as_deref(), Some("last-resort"));
        assert!(result.quality_degraded);
        assert_eq!(result.scale_percent, SMART_MIN_SCALE_PERCENT);
        assert!(result.quality < SIZE_PRIORITY_QUALITY);
        assert!(result.output_size <= target);

        // 同样紧的目标，「只缩尺寸」不降质：明确拒绝
        let refused = compress_target_size(&source, &output, target, Priority::SizeOnly, &silent)
            .unwrap_err();
        assert!(refused.to_string().contains("只缩尺寸"));
        let refused = compress_target_size(&source, &output, 100, Priority::QualityOnly, &silent)
            .unwrap_err();
        assert!(refused.to_string().contains("只降画质"));
        let refused =
            compress_target_size(&source, &output, 100, Priority::SizeFirst, &silent).unwrap_err();
        assert!(refused.to_string().contains("物理不可达"));
        let _ = std::fs::remove_file(&output);
        let _ = std::fs::remove_file(&source);
    }

    /// 无损格式没有质量维度：报错引导
    #[test]
    fn lossless_source_is_refused() {
        let source = scratch_path("lossless.png");
        let pixels: RgbaImage = ImageBuffer::from_pixel(8, 8, Rgba([1, 2, 3, 255]));
        std::fs::write(&source, codec::encode_image(&pixels, "png", 90).unwrap()).unwrap();
        let refused = compress_target_size(
            &source,
            &scratch_path("x.jpg"),
            10,
            Priority::SizeFirst,
            &silent,
        )
        .unwrap_err();
        assert!(refused.to_string().contains("无质量维度"));
        let _ = std::fs::remove_file(&source);
    }

    /// 无损源图走单步 convert_target_size 直接压成目标体积 JPEG（零中间 JPEG 二次劣化，保留源图真实体积）
    #[test]
    fn convert_target_size_encodes_png_directly_to_jpeg() {
        let source = scratch_path("single-pass.png");
        let output = scratch_path("single-pass.jpg");
        let mut state = 0xCAFE_BABEu32;
        let pixels: RgbaImage = ImageBuffer::from_fn(400, 400, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Rgba([
                (state >> 24) as u8,
                (state >> 16) as u8,
                (state >> 8) as u8,
                255,
            ])
        });
        let png_bytes = codec::encode_image(&pixels, "png", 90).unwrap();
        std::fs::write(&source, &png_bytes).unwrap();
        let target = 24_000;
        let result = convert_target_size_with_exif(
            &source,
            &output,
            target,
            Priority::SizeFirst,
            false,
            &silent,
        )
        .unwrap();
        assert_eq!(result.source_format, "png");
        assert_eq!(result.target_format, "jpg");
        assert_eq!(result.original_size, byte_count(&png_bytes));
        assert!(result.output_size <= target);
        assert!(result.scale_percent < 100);
        let _ = std::fs::remove_file(&source);
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn priority_names_round_trip() {
        for name in Priority::NAMES {
            assert!(Priority::parse(name).is_some(), "{name}");
        }
        assert_eq!(Priority::parse("size"), Some(Priority::SizeFirst));
        assert_eq!(Priority::parse("quality"), Some(Priority::QualityFirst));
        assert_eq!(Priority::parse("both"), None);
    }
}
