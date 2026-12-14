//! 图片引擎里交给内置 FFmpeg 的那几条路的端到端：子进程 = 真的 zpack 二进制 + 内部命令（`__ffmpeg` /
//! `__ffprobe`），子进程里进程内直调官方 main。没跑过静态产线的开发机上（库不在）这些测试直接跳过。
//!
//! 夹具在 `tests/fixtures/image-libav/`，全是合成的，来历见同目录的 `make.sh`。无损的那几张解出来必须与
//! 各自的源图逐像素相同；HDR 家族的期望值是已知的颜色，有损的 HEIC 离源图在容差之内。

use std::path::{Path, PathBuf};

use ::image::RgbaImage;
use rust_core::image as engine;
use rust_core::image::{ImageInfo, InfoReport};
use rust_core::media::ffmpegcli::Tool;
use rust_core::media::toolprocess::ToolRunner;

/// 夹具目录
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/image-libav");

/// 有损压缩允许的单通道最大差（JPEG 质量 90、Radiance HDR 的 8 位尾数）
const LOSSY_TOLERANCE: i32 = 12;

/// 有损的 HEIC（sips 的缺省质量）离源图允许的单通道最大差——24×16 的小图上实测 15
const HEIC_LOSSY_TOLERANCE: i32 = 16;

/// SDR 值域的 EXR 夹具 `sdr.exr`：8×6 的单色，浮点值 R : G : B = 0.5 : 0.25 : 0.75；
/// 这是它折成 8 位之后的颜色（乘 255、四舍五入）
const SDR_PIXEL: [u8; 4] = [128, 64, 191, 255];

/// 真 HDR 夹具 `true.exr` / `true.hdr`：8×6 的单色，亮度 R : G : B = 4 : 2 : 1；
/// 这是它滚降之后的颜色（Reinhard：白点压到 255，其余按比例）
const TONE_MAPPED: [u8; 4] = [255, 191, 135, 255];

/// 用完即删的临时目录
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("zpack-image-libav-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    /// 临时目录里的一个路径
    fn path(&self, name: &str) -> String {
        self.0
            .join(name)
            .to_str()
            .expect("临时目录路径是 UTF-8")
            .to_string()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 把引擎指到真二进制；内置的 ffmpeg / ffprobe 不在时返回 false（用例跳过）
fn engine_ready() -> bool {
    if !Tool::Ffmpeg.available() || !Tool::Ffprobe.available() {
        return false;
    }
    engine::set_tool_runner(ToolRunner::new(env!("CARGO_BIN_EXE_zpack")));
    true
}

fn fixture(name: &str) -> String {
    Path::new(FIXTURES)
        .join(name)
        .to_str()
        .expect("夹具路径是 UTF-8")
        .to_string()
}

/// 读一张 PNG 的像素
fn png_pixels(path: &str) -> RgbaImage {
    ::image::ImageReader::open(path)
        .expect("打开 PNG")
        .decode()
        .expect("解 PNG")
        .into_rgba8()
}

/// 两张图逐像素比：尺寸相同、每个通道的差都在 `tolerance` 之内
fn assert_close(actual: &RgbaImage, expected: &RgbaImage, tolerance: i32, label: &str) {
    assert_eq!(actual.dimensions(), expected.dimensions(), "{label}：尺寸");
    let worst = actual
        .pixels()
        .zip(expected.pixels())
        .flat_map(|(mine, want)| {
            mine.0
                .iter()
                .zip(want.0.iter())
                .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
        })
        .max()
        .unwrap_or(0);
    assert!(
        worst <= tolerance,
        "{label}：最大通道差 {worst}，允许 {tolerance}"
    );
}

/// 把图片转成 PNG（输出落在临时目录里）并读出像素
fn convert_to_pixels(scratch: &ScratchDir, input: &str, label: &str) -> Result<RgbaImage, String> {
    let output = scratch.path(&format!("{label}.png"));
    engine::convert(input, &output, 90)
        .map(|_| png_pixels(&output))
        .map_err(|reason| reason.to_string())
}

/// `image info` 的常规字段（HEIC 家族的形态里也装着同一份）
fn info_of(path: &str) -> ImageInfo {
    match engine::info(path).expect("读 info") {
        InfoReport::Image(info) => info,
        InfoReport::Heic { info, .. } => info,
    }
}

/// 用二进制自己的 ffmpeg 造一张夹具：`args` 是输入与输出选项，输出路径接在最后
fn make_with_ffmpeg(scratch: &ScratchDir, name: &str, args: &[&str]) -> String {
    let output = scratch.path(name);
    let mut argv: Vec<String> = ["-v", "error", "-nostdin", "-y"]
        .iter()
        .chain(args.iter())
        .map(|item| item.to_string())
        .collect();
    argv.push(output.clone());
    let run = ToolRunner::new(env!("CARGO_BIN_EXE_zpack"))
        .run(Tool::Ffmpeg, &argv)
        .expect("起 ffmpeg");
    assert_eq!(run.exit_code, 0, "造 {name}：{}", run.stderr_text());
    output
}

/// 无损的夹具：解出来与各自的源图逐像素相同。表里每一条走的是不同的路——
/// 一维传真（缺口读取器）、二维传真（FFmpeg 看日志）、低位在前的位序（内存里归一）、`.xz` 流的 LZMA、
/// 无损 JPEG（FFmpeg 严格）、12 位的无损 JPEG（按精度折回 8 位）、无损的 AVIF（含透明通道）
#[test]
fn lossless_fixtures_decode_to_their_sources() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("lossless");
    for (source, fixture_name) in [
        ("bilevel.png", "fax-1d.tif"),
        ("bilevel.png", "fax-2d.tif"),
        ("bilevel.png", "fax-2d-lsb.tif"),
        ("bilevel.png", "lsb-lzw.tif"),
        ("bilevel.png", "lsb-packbits.tif"),
        ("rgb16.png", "lzma-xz.tif"),
        ("rgb16.png", "lossless.jpg"),
        ("rgb16.png", "lossless-12.jpg"),
        ("rgb16.png", "plain.avif"),
        ("alpha-source.png", "alpha.avif"),
    ] {
        let expected = png_pixels(&fixture(source));
        let decoded = convert_to_pixels(&scratch, &fixture(fixture_name), fixture_name)
            .unwrap_or_else(|reason| panic!("{fixture_name} 应当解得出来：{reason}"));
        assert_close(&decoded, &expected, 0, fixture_name);
    }
}

/// AVIF 的透明通道是容器里的另一张辅助图，FFmpeg 不会自己并上去：并了之后透明处才是透明的
#[test]
fn avif_keeps_its_alpha_channel() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("alpha");
    let decoded = convert_to_pixels(&scratch, &fixture("alpha.avif"), "alpha").expect("解 AVIF");
    let (width, height) = decoded.dimensions();
    // 源图的 alpha 从顶行的 255 降到底行的 0
    assert_eq!(decoded.get_pixel(0, 0).0[3], 255);
    assert_eq!(decoded.get_pixel(width - 1, height - 1).0[3], 0);
    // 颜色通道也在（不是整片黑）
    assert_ne!(decoded.get_pixel(width - 1, 0).0[..3], [0, 0, 0]);
    let info = info_of(&fixture("alpha.avif"));
    assert_eq!((info.width, info.height), (24, 16));
    assert_eq!(info.format, "avif");
}

/// HEIC 的尺寸与方向记在主条目的属性里：`irot` 的角度折成 EXIF Orientation，转出来的图四个角的颜色跟着换。
/// 源图四个色块：左上红、右上绿、左下蓝、右下白
#[test]
fn heic_rotation_follows_the_container() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("heic");
    // （夹具，方向，观看态尺寸，转出来之后的左上 / 右上 / 左下 / 右下）
    let blocks = [
        ("straight.heic", 1, (24, 16), ["红", "绿", "蓝", "白"]),
        ("rotated-1.heic", 8, (16, 24), ["绿", "白", "红", "蓝"]),
        ("rotated-2.heic", 3, (24, 16), ["白", "蓝", "绿", "红"]),
        ("rotated-3.heic", 6, (16, 24), ["蓝", "红", "白", "绿"]),
    ];
    for (fixture_name, orientation, extent, corners) in blocks {
        let path = fixture(fixture_name);
        let info = info_of(&path);
        assert_eq!(info.orientation, orientation, "{fixture_name}：方向");
        assert_eq!(
            (info.width, info.height),
            (24, 16),
            "{fixture_name}：存储尺寸"
        );
        let decoded = convert_to_pixels(&scratch, &path, fixture_name).expect("解 HEIC");
        assert_eq!(decoded.dimensions(), extent, "{fixture_name}：观看态尺寸");
        let (width, height) = decoded.dimensions();
        let corner = |x: u32, y: u32| colour_name(decoded.get_pixel(x, y).0);
        assert_eq!(corner(1, 1), corners[0], "{fixture_name}：左上");
        assert_eq!(corner(width - 2, 1), corners[1], "{fixture_name}：右上");
        assert_eq!(corner(1, height - 2), corners[2], "{fixture_name}：左下");
        assert_eq!(
            corner(width - 2, height - 2),
            corners[3],
            "{fixture_name}：右下"
        );
    }
}

/// 色块的颜色：三通道都亮的是白，否则看哪个通道最大
fn colour_name(rgba: [u8; 4]) -> &'static str {
    let [red, green, blue, _] = rgba.map(i32::from);
    if red.min(green).min(blue) > 180 {
        "白"
    } else if red >= green && red >= blue {
        "红"
    } else if green >= blue {
        "绿"
    } else {
        "蓝"
    }
}

/// HDR 家族：EXR 与 Radiance HDR 里超过 1 的亮度做 Reinhard 滚降（4 : 2 : 1 → 255 : 191 : 135），
/// SDR 值域的 EXR 与无损的 JPEG XL 原样回来
#[test]
fn hdr_family_decodes_with_tone_mapping() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("hdr");

    // JPEG XL：从源图无损编码，解回来逐像素相同
    let lossless = fixture("lossless.jxl");
    let decoded = convert_to_pixels(&scratch, &lossless, "lossless.jxl").expect("解 JPEG XL");
    assert_close(
        &decoded,
        &png_pixels(&fixture("rgb16.png")),
        0,
        "lossless.jxl",
    );
    assert_eq!(info_of(&lossless).format, "jxl");

    for (name, expected) in [
        ("sdr.exr", SDR_PIXEL),
        ("true.exr", TONE_MAPPED),
        ("true.hdr", TONE_MAPPED),
    ] {
        let path = fixture(name);
        let decoded = convert_to_pixels(&scratch, &path, name)
            .unwrap_or_else(|reason| panic!("{name}：{reason}"));
        assert_eq!(decoded.dimensions(), (8, 6), "{name}：尺寸");
        for pixel in decoded.pixels() {
            assert_eq!(pixel.0, expected, "{name}：颜色");
        }
        assert_eq!(
            info_of(&path).format,
            Path::new(name)
                .extension()
                .and_then(|extension| extension.to_str())
                .expect("夹具有扩展名")
        );
    }

    // Radiance HDR 的 RGBE 只留 8 位尾数：在容差之内（现场从源图造）
    let radiance = make_with_ffmpeg(
        &scratch,
        "plain.hdr",
        &["-i", &fixture("rgb96.png"), "-frames:v", "1"],
    );
    let decoded = convert_to_pixels(&scratch, &radiance, "plain.hdr").expect("解 Radiance HDR");
    assert_close(
        &decoded,
        &png_pixels(&fixture("rgb96.png")),
        LOSSY_TOLERANCE,
        "plain.hdr",
    );
}

/// HEIC 的透明通道同样是容器里另一张辅助图（并了之后底行才是透明的）；多块拼的大图按主条目的尺寸
/// 拼出整幅——ffprobe 报的是瓦片的 512×512
#[test]
fn heic_alpha_and_grid() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("heic-extra");

    let decoded = convert_to_pixels(&scratch, &fixture("alpha.heic"), "alpha.heic")
        .expect("解带透明通道的 HEIC");
    assert_close(
        &decoded,
        &png_pixels(&fixture("alpha-source.png")),
        HEIC_LOSSY_TOLERANCE,
        "alpha.heic",
    );
    // 透明通道真的在：源图的 alpha 从顶行的 255 降到底行的 0，丢了的话全是 255
    let (width, height) = decoded.dimensions();
    assert!(
        decoded.get_pixel(0, 0).0[3] > 247,
        "顶行该是不透明的：{}",
        decoded.get_pixel(0, 0).0[3]
    );
    assert!(
        decoded.get_pixel(width - 1, height - 1).0[3] < 8,
        "底行该是透明的：{}",
        decoded.get_pixel(width - 1, height - 1).0[3]
    );

    let grid = fixture("grid.heic");
    let info = info_of(&grid);
    assert_eq!(
        (info.width, info.height),
        (1100, 300),
        "整幅的尺寸，不是瓦片的"
    );
    let decoded = convert_to_pixels(&scratch, &grid, "grid.heic").expect("解多块拼的 HEIC");
    assert_eq!(decoded.dimensions(), (1100, 300));
    assert_close(
        &decoded,
        &png_pixels(&fixture("grid-source.png")),
        HEIC_LOSSY_TOLERANCE,
        "grid.heic",
    );
}

/// 有损的 JPEG 长尾：横向采样因子 3 与 12 位的 Huffman 编码——库不认，FFmpeg 认；尺寸对、颜色离源图不远
#[test]
fn lossy_jpeg_tails_decode() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("lossy");
    let expected = png_pixels(&fixture("smooth.png"));
    for fixture_name in ["sample-3x1.jpg", "huffman-12.jpg"] {
        let decoded = convert_to_pixels(&scratch, &fixture(fixture_name), fixture_name)
            .unwrap_or_else(|reason| panic!("{fixture_name} 应当解得出来：{reason}"));
        assert_close(&decoded, &expected, LOSSY_TOLERANCE, fixture_name);
    }
}

/// 坏了的、哪边都不支持的：报错，不吐半幅图。截断的无损 JPEG、翻坏了字节的二维传真、算术编码的 JPEG
#[test]
fn damaged_and_unsupported_files_fail() {
    if !engine_ready() {
        return;
    }
    let scratch = ScratchDir::new("damaged");
    for (fixture_name, needle) in [
        ("lossless-truncated.jpg", "无法解码"),
        ("fax-2d-flipped.tif", "传真数据损坏"),
        ("arith.jpg", "暂不支持算术编码的 JPEG"),
    ] {
        let output = scratch.path(&format!("{fixture_name}.png"));
        let reason = engine::convert(&fixture(fixture_name), &output, 90)
            .expect_err(fixture_name)
            .to_string();
        assert!(reason.contains(needle), "{fixture_name}：{reason}");
        assert!(
            !Path::new(&output).exists(),
            "{fixture_name}：失败不留半成品"
        );
    }
}
