//! 扩展图片格式纯 Rust 编解码器（零新依赖）：
//! - ICO 读取（PNG-in-ICO 与 24/32/8 位 DIB BMP-in-ICO，自动挑选最高分辨率帧）
//! - TGA 读取（无压缩 & RLE 真彩 16/24/32 位与 8 位灰度，兼容左上/左下原点）
//! - PCX 读与写（ZSoft PCX v5 24-bit 三平面 RLE 编码；24-bit 三平面 & 8-bit 调色板/灰度解码）
//! - 动图 GIF 多帧检测与无损保帧缩放（基于 `image::codecs::gif`）

use std::fs::File;
use std::io::{BufReader, Cursor};

use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::{AnimationDecoder as _, Delay, Frame, ImageFormat, Rgba, RgbaImage};

use crate::archive::EngineError;

use super::codec::MAX_DECODE_PIXELS;
use super::geometry;
use super::headers::ImageHeader;

/// 纯 Rust 扩展输入格式枚举（不在 `image` crate 启用 feature 列表内的格式）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtraInputFormat {
    Ico,
    Tga,
    Pcx,
    Icns,
    Qoi,
    Psd,
    Svg,
    PeIcon,
}

impl ExtraInputFormat {
    pub(crate) fn format_name(self) -> &'static str {
        match self {
            ExtraInputFormat::Ico => "ico",
            ExtraInputFormat::Tga => "tga",
            ExtraInputFormat::Pcx => "pcx",
            ExtraInputFormat::Icns => "icns",
            ExtraInputFormat::Qoi => "qoi",
            ExtraInputFormat::Psd => "psd",
            ExtraInputFormat::Svg => "svg",
            ExtraInputFormat::PeIcon => "pe-icon",
        }
    }
}

/// 按魔数与路径扩展名识别 ICO / TGA / PCX / ICNS / QOI / PSD / SVG / PE(EXE/DLL)（不抢占标准六格式）
pub(crate) fn sniff_extra(head: &[u8], path: &str) -> Option<ExtraInputFormat> {
    if head.starts_with(b"icns") && head.len() >= 8 {
        return Some(ExtraInputFormat::Icns);
    }
    if head.starts_with(b"qoif") && head.len() >= 14 {
        return Some(ExtraInputFormat::Qoi);
    }
    if head.starts_with(b"8BPS") && head.len() >= 26 {
        return Some(ExtraInputFormat::Psd);
    }
    let ext = crate::contract::gopath::ext(path).to_ascii_lowercase();
    if super::svg::looks_like_svg(head, path) {
        return Some(ExtraInputFormat::Svg);
    }
    if head.starts_with(b"MZ") && matches!(ext.as_str(), ".exe" | ".dll" | ".mun" | ".ocx") {
        return Some(ExtraInputFormat::PeIcon);
    }
    if head.len() >= 6
        && head[0] == 0
        && head[1] == 0
        && (head[2] == 1 || head[2] == 2)
        && head[3] == 0
        && u16::from_le_bytes([head[4], head[5]]) >= 1
    {
        return Some(ExtraInputFormat::Ico);
    }
    if head.len() >= 4
        && head[0] == 0x0A
        && head[1] <= 5
        && (head[2] == 0 || head[2] == 1)
        && matches!(head[3], 1 | 2 | 4 | 8)
    {
        return Some(ExtraInputFormat::Pcx);
    }
    if ext == ".tga" && looks_like_tga_header(head) {
        return Some(ExtraInputFormat::Tga);
    }
    if ext == ".ico" || ext == ".cur" {
        return Some(ExtraInputFormat::Ico);
    }
    if ext == ".pcx" {
        return Some(ExtraInputFormat::Pcx);
    }
    if ext == ".icns" {
        return Some(ExtraInputFormat::Icns);
    }
    if ext == ".qoi" {
        return Some(ExtraInputFormat::Qoi);
    }
    if ext == ".psd" || ext == ".psb" {
        return Some(ExtraInputFormat::Psd);
    }
    None
}

fn looks_like_tga_header(head: &[u8]) -> bool {
    if head.len() < 18 {
        return false;
    }
    let color_map_type = head[1];
    let image_type = head[2];
    let width = u16::from_le_bytes([head[12], head[13]]);
    let height = u16::from_le_bytes([head[14], head[15]]);
    let bpp = head[16];
    color_map_type <= 1
        && matches!(image_type, 2 | 3 | 10 | 11)
        && width > 0
        && height > 0
        && matches!(bpp, 8 | 16 | 24 | 32)
}

/// 读取扩展格式文件头
pub(crate) fn read_extra_header(
    bytes: &[u8],
    format: ExtraInputFormat,
) -> Result<ImageHeader, String> {
    match format {
        ExtraInputFormat::Ico => read_ico_header(bytes),
        ExtraInputFormat::Tga => read_tga_header(bytes),
        ExtraInputFormat::Pcx => read_pcx_header(bytes),
        ExtraInputFormat::Icns => super::design_formats::read_icns_header(bytes),
        ExtraInputFormat::Qoi => super::design_formats::read_qoi_header(bytes),
        ExtraInputFormat::Psd => super::design_formats::read_psd_header(bytes),
        ExtraInputFormat::Svg => super::svg::read_svg_header(bytes),
        ExtraInputFormat::PeIcon => super::design_formats::read_pe_icon_header(bytes),
    }
}

/// 解码扩展格式像素为观看态 RGBA8
pub(crate) fn decode_extra(
    bytes: &[u8],
    format: ExtraInputFormat,
) -> Result<RgbaImage, EngineError> {
    match format {
        ExtraInputFormat::Ico => decode_ico(bytes),
        ExtraInputFormat::Tga => decode_tga(bytes),
        ExtraInputFormat::Pcx => decode_pcx(bytes),
        ExtraInputFormat::Icns => super::design_formats::decode_icns(bytes),
        ExtraInputFormat::Qoi => super::design_formats::decode_qoi(bytes),
        ExtraInputFormat::Psd => super::design_formats::decode_psd(bytes),
        ExtraInputFormat::Svg => super::svg::decode_svg(bytes),
        ExtraInputFormat::PeIcon => super::design_formats::decode_pe_icon(bytes),
    }
}

fn check_pixel_limit(width: u32, height: u32) -> Result<(), EngineError> {
    if width == 0 || height == 0 {
        return Err(EngineError::Message("图片宽或高为 0".to_string()));
    }
    let pixels = (width as usize).saturating_mul(height as usize);
    if pixels > MAX_DECODE_PIXELS {
        return Err(EngineError::Message("图片过大，超出解码内存上限".to_string()));
    }
    Ok(())
}

// ── ICO 读取 ──

struct IcoEntry {
    width: u32,
    height: u32,
    bit_count: u16,
    bytes_in_res: usize,
    offset: usize,
}

fn parse_ico_entries(bytes: &[u8]) -> Result<Vec<IcoEntry>, String> {
    if bytes.len() < 6 {
        return Err("ICO 文件头不完整".to_string());
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    let kind = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
    if reserved != 0 || (kind != 1 && kind != 2) || count == 0 {
        return Err("不是有效的 ICO / CUR 文件".to_string());
    }
    let dir_end = 6usize
        .checked_add(count.checked_mul(16).ok_or("ICO 目录溢出")?)
        .ok_or("ICO 目录溢出")?;
    if bytes.len() < dir_end {
        return Err("ICO 目录表被截断".to_string());
    }
    let mut entries = Vec::with_capacity(count);
    for idx in 0..count {
        let base = 6 + idx * 16;
        let raw_w = bytes[base];
        let raw_h = bytes[base + 1];
        let width = if raw_w == 0 { 256 } else { u32::from(raw_w) };
        let height = if raw_h == 0 { 256 } else { u32::from(raw_h) };
        let bit_count = u16::from_le_bytes([bytes[base + 6], bytes[base + 7]]);
        let bytes_in_res = u32::from_le_bytes([
            bytes[base + 8],
            bytes[base + 9],
            bytes[base + 10],
            bytes[base + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            bytes[base + 12],
            bytes[base + 13],
            bytes[base + 14],
            bytes[base + 15],
        ]) as usize;
        entries.push(IcoEntry {
            width,
            height,
            bit_count,
            bytes_in_res,
            offset,
        });
    }
    Ok(entries)
}

fn best_ico_entry(entries: &[IcoEntry]) -> Option<&IcoEntry> {
    entries
        .iter()
        .max_by_key(|entry| (entry.width.saturating_mul(entry.height), entry.bit_count))
}

fn read_ico_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    let entries = parse_ico_entries(bytes)?;
    let best = best_ico_entry(&entries).ok_or("ICO 不包含任何图像帧")?;
    Ok(ImageHeader {
        width: best.width,
        height: best.height,
        color_model: "nrgba",
        orientation: 0,
    })
}

fn decode_ico(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let entries = parse_ico_entries(bytes).map_err(EngineError::Message)?;
    let best = best_ico_entry(&entries)
        .ok_or_else(|| EngineError::Message("ICO 不包含任何图像帧".to_string()))?;
    let end = best
        .offset
        .checked_add(best.bytes_in_res)
        .filter(|e| *e <= bytes.len())
        .ok_or_else(|| EngineError::Message("ICO 帧数据偏移越界".to_string()))?;
    let payload = &bytes[best.offset..end];

    // 现代 PNG-in-ICO（Windows Vista+ 及 zpack 写出的标准 ICO）
    if payload.starts_with(b"\x89PNG\r\n\x1a\n") {
        let decoded = image::load_from_memory_with_format(payload, ImageFormat::Png)
            .map_err(|err| EngineError::Message(format!("解码 ICO 内嵌 PNG 失败: {err}")))?;
        return Ok(decoded.into_rgba8());
    }

    // 传统 DIB BMP-in-ICO（BITMAPINFOHEADER，高度为双倍 XOR+AND）
    decode_ico_dib(payload, best.width, best.height)
}

fn decode_ico_dib(dib: &[u8], fallback_w: u32, fallback_h: u32) -> Result<RgbaImage, EngineError> {
    if dib.len() < 40 {
        return Err(EngineError::Message("ICO DIB 头不完整".to_string()));
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(EngineError::Message("ICO DIB 头长度非法".to_string()));
    }
    let raw_w = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let raw_h = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    let bpp = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;
    if compression != 0 {
        return Err(EngineError::Message(
            "暂不支持压缩 DIB 编码的旧版 ICO".to_string(),
        ));
    }
    let width = if raw_w > 0 { raw_w as u32 } else { fallback_w };
    let height = if raw_h != 0 {
        (raw_h.unsigned_abs() / 2).max(1)
    } else {
        fallback_h
    };
    check_pixel_limit(width, height)?;

    let palette_entries = if bpp <= 8 {
        if clr_used > 0 { clr_used } else { 1usize << bpp }
    } else {
        0
    };
    let palette_offset = header_size;
    let xor_offset = palette_offset + palette_entries * 4;
    if xor_offset > dib.len() {
        return Err(EngineError::Message("ICO 调色板被截断".to_string()));
    }
    let xor_stride = (((width as usize) * usize::from(bpp)).div_ceil(32)) * 4;
    let and_stride = ((width as usize).div_ceil(32)) * 4;
    let and_offset = xor_offset + xor_stride * (height as usize);

    let mut image = RgbaImage::new(width, height);
    let bottom_up = raw_h > 0;
    for row in 0..(height as usize) {
        let src_y = if bottom_up {
            (height as usize) - 1 - row
        } else {
            row
        };
        let row_start = xor_offset + src_y * xor_stride;
        for col in 0..(width as usize) {
            let mut pixel = match bpp {
                32 => {
                    let pos = row_start + col * 4;
                    if pos + 4 > dib.len() {
                        return Err(EngineError::Message("ICO 32-bit 像素数据被截断".to_string()));
                    }
                    Rgba([dib[pos + 2], dib[pos + 1], dib[pos], dib[pos + 3]])
                }
                24 => {
                    let pos = row_start + col * 3;
                    if pos + 3 > dib.len() {
                        return Err(EngineError::Message("ICO 24-bit 像素数据被截断".to_string()));
                    }
                    Rgba([dib[pos + 2], dib[pos + 1], dib[pos], 255])
                }
                8 => {
                    let pos = row_start + col;
                    if pos >= dib.len() {
                        return Err(EngineError::Message("ICO 8-bit 像素数据被截断".to_string()));
                    }
                    let idx = usize::from(dib[pos]);
                    let pal = palette_offset + idx * 4;
                    if pal + 3 >= dib.len() {
                        Rgba([0, 0, 0, 255])
                    } else {
                        Rgba([dib[pal + 2], dib[pal + 1], dib[pal], 255])
                    }
                }
                _ => {
                    return Err(EngineError::Message(format!(
                        "暂不支持 {bpp}-bit 旧版 DIB ICO"
                    )));
                }
            };
            if bpp != 32 && and_offset + src_y * and_stride + (col / 8) < dib.len() {
                let mask_byte = dib[and_offset + src_y * and_stride + (col / 8)];
                let transparent = ((mask_byte >> (7 - (col % 8))) & 1) != 0;
                if transparent {
                    pixel.0[3] = 0;
                }
            }
            image.put_pixel(col as u32, row as u32, pixel);
        }
    }
    Ok(image)
}

// ── TGA 读取 ──

fn read_tga_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    if bytes.len() < 18 {
        return Err("TGA 文件头不完整".to_string());
    }
    let image_type = bytes[2];
    if !matches!(image_type, 2 | 3 | 10 | 11) {
        return Err(format!("不支持的 TGA 图像类型: {image_type}"));
    }
    let width = u32::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    let height = u32::from(u16::from_le_bytes([bytes[14], bytes[15]]));
    let bpp = bytes[16];
    if width == 0 || height == 0 {
        return Err("TGA 宽或高为 0".to_string());
    }
    let color_model = match bpp {
        8 => "gray",
        32 => "nrgba",
        16 | 24 => "rgba",
        _ => return Err(format!("不支持的 TGA 位深: {bpp}")),
    };
    Ok(ImageHeader {
        width,
        height,
        color_model,
        orientation: 0,
    })
}

fn decode_tga(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let header = read_tga_header(bytes).map_err(EngineError::Message)?;
    check_pixel_limit(header.width, header.height)?;

    let id_len = usize::from(bytes[0]);
    let color_map_type = bytes[1];
    let image_type = bytes[2];
    let color_map_len = usize::from(u16::from_le_bytes([bytes[5], bytes[6]]));
    let color_map_entry_bits = usize::from(bytes[7]);
    let color_map_bytes = if color_map_type != 0 {
        color_map_len.saturating_mul(color_map_entry_bits.div_ceil(8))
    } else {
        0
    };
    let bpp = usize::from(bytes[16]);
    let bytes_per_pixel = bpp / 8;
    let descriptor = bytes[17];
    let top_origin = (descriptor & 0x20) != 0;
    let right_origin = (descriptor & 0x10) != 0;
    let is_rle = image_type == 10 || image_type == 11;

    let mut cursor = 18usize
        .saturating_add(id_len)
        .saturating_add(color_map_bytes);
    if cursor > bytes.len() {
        return Err(EngineError::Message("TGA 像素数据偏移越界".to_string()));
    }

    let total_pixels = (header.width as usize) * (header.height as usize);
    let mut raw_pixels: Vec<Rgba<u8>> = Vec::with_capacity(total_pixels);

    let read_pixel = |pos: &mut usize| -> Result<Rgba<u8>, EngineError> {
        if *pos + bytes_per_pixel > bytes.len() {
            return Err(EngineError::Message("TGA 像素数据被截断".to_string()));
        }
        let slice = &bytes[*pos..*pos + bytes_per_pixel];
        *pos += bytes_per_pixel;
        Ok(match bpp {
            8 => Rgba([slice[0], slice[0], slice[0], 255]),
            16 => {
                let raw = u16::from_le_bytes([slice[0], slice[1]]);
                let b = (((raw & 0x1F) * 255) / 31) as u8;
                let g = ((((raw >> 5) & 0x1F) * 255) / 31) as u8;
                let r = ((((raw >> 10) & 0x1F) * 255) / 31) as u8;
                Rgba([r, g, b, 255])
            }
            24 => Rgba([slice[2], slice[1], slice[0], 255]),
            32 => Rgba([slice[2], slice[1], slice[0], slice[3]]),
            _ => unreachable!("位深已在头部校验"),
        })
    };

    if is_rle {
        while raw_pixels.len() < total_pixels {
            if cursor >= bytes.len() {
                return Err(EngineError::Message("TGA RLE 流提前结束".to_string()));
            }
            let packet = bytes[cursor];
            cursor += 1;
            let run_len = usize::from(packet & 0x7F) + 1;
            if (packet & 0x80) != 0 {
                let px = read_pixel(&mut cursor)?;
                let take = run_len.min(total_pixels - raw_pixels.len());
                for _ in 0..take {
                    raw_pixels.push(px);
                }
            } else {
                let take = run_len.min(total_pixels - raw_pixels.len());
                for _ in 0..take {
                    raw_pixels.push(read_pixel(&mut cursor)?);
                }
            }
        }
    } else {
        for _ in 0..total_pixels {
            raw_pixels.push(read_pixel(&mut cursor)?);
        }
    }

    let mut image = RgbaImage::new(header.width, header.height);
    let w = header.width as usize;
    let h = header.height as usize;
    for row in 0..h {
        let dst_y = if top_origin { row } else { h - 1 - row };
        for col in 0..w {
            let dst_x = if right_origin { w - 1 - col } else { col };
            image.put_pixel(dst_x as u32, dst_y as u32, raw_pixels[row * w + col]);
        }
    }
    Ok(image)
}

// ── PCX 编码与解码（ZSoft PCX v5） ──

fn read_pcx_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    if bytes.len() < 128 {
        return Err("PCX 文件头不完整".to_string());
    }
    if bytes[0] != 0x0A {
        return Err("文件头不是 PCX（缺少 0x0A 魔数）".to_string());
    }
    let xmin = u16::from_le_bytes([bytes[4], bytes[5]]);
    let ymin = u16::from_le_bytes([bytes[6], bytes[7]]);
    let xmax = u16::from_le_bytes([bytes[8], bytes[9]]);
    let ymax = u16::from_le_bytes([bytes[10], bytes[11]]);
    if xmax < xmin || ymax < ymin {
        return Err("PCX 尺寸范围非法".to_string());
    }
    let width = u32::from(xmax - xmin) + 1;
    let height = u32::from(ymax - ymin) + 1;
    let bpp = bytes[3];
    let nplanes = bytes[65];
    let color_model = match (bpp, nplanes) {
        (8, 3) => "rgba",
        (8, 1) => "other",
        _ => return Err(format!("暂不支持 PCX 位深/平面组合: {bpp}bit × {nplanes} 平面")),
    };
    Ok(ImageHeader {
        width,
        height,
        color_model,
        orientation: 0,
    })
}

/// 编码 ZSoft PCX v5 24-bit（3 平面 × 8 位，标准 RLE 行压缩）
pub(crate) fn encode_pcx(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    let (width, height) = pixels.dimensions();
    if width == 0 || height == 0 {
        return Err(EngineError::Message("编码 pcx 失败: 图片尺寸为空".to_string()));
    }
    if width > 65_535 || height > 65_535 {
        return Err(EngineError::Message(
            "编码 pcx 失败: PCX 单边尺寸上限为 65535 像素".to_string(),
        ));
    }
    let bytes_per_line = (width as usize) + ((width as usize) & 1);
    let mut output = Vec::with_capacity(128 + bytes_per_line * (height as usize) * 3);

    // 128 字节 PCX v5 头
    let mut header = [0u8; 128];
    header[0] = 0x0A; // ZSoft manufacturer
    header[1] = 5; // Version 5 (24-bit truecolor)
    header[2] = 1; // RLE encoding
    header[3] = 8; // 8 bits per plane
    // xmin=0, ymin=0
    header[8..10].copy_from_slice(&((width - 1) as u16).to_le_bytes());
    header[10..12].copy_from_slice(&((height - 1) as u16).to_le_bytes());
    header[12..14].copy_from_slice(&72u16.to_le_bytes()); // HRes DPI
    header[14..16].copy_from_slice(&72u16.to_le_bytes()); // VRes DPI
    header[65] = 3; // 3 planes (R, G, B)
    header[66..68].copy_from_slice(&(bytes_per_line as u16).to_le_bytes());
    header[68..70].copy_from_slice(&1u16.to_le_bytes()); // Palette info: color
    output.extend_from_slice(&header);

    let mut plane_buf = vec![0u8; bytes_per_line];
    for row in 0..height {
        for channel in 0..3usize {
            for col in 0..width {
                plane_buf[col as usize] = pixels.get_pixel(col, row).0[channel];
            }
            if bytes_per_line > width as usize {
                plane_buf[width as usize] = 0;
            }
            encode_pcx_rle_line(&plane_buf, &mut output);
        }
    }
    Ok(output)
}

fn encode_pcx_rle_line(line: &[u8], out: &mut Vec<u8>) {
    let mut idx = 0usize;
    while idx < line.len() {
        let value = line[idx];
        let mut run = 1usize;
        while idx + run < line.len() && line[idx + run] == value && run < 63 {
            run += 1;
        }
        if run > 1 || (value & 0xC0) == 0xC0 {
            out.push(0xC0 | (run as u8));
            out.push(value);
        } else {
            out.push(value);
        }
        idx += run;
    }
}

/// 解码 PCX（支持 24-bit 3 平面与 8-bit 256 色调色板 / 灰度）
fn decode_pcx(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let header = read_pcx_header(bytes).map_err(EngineError::Message)?;
    check_pixel_limit(header.width, header.height)?;

    let encoding = bytes[2];
    let nplanes = usize::from(bytes[65]);
    let bytes_per_line = usize::from(u16::from_le_bytes([bytes[66], bytes[67]]));
    if bytes_per_line < header.width as usize {
        return Err(EngineError::Message("PCX 行步长小于图像宽度".to_string()));
    }
    let scanline_total = bytes_per_line
        .checked_mul(nplanes)
        .ok_or_else(|| EngineError::Message("PCX 扫描行溢出".to_string()))?;

    let mut cursor = 128usize;
    let mut scanlines = vec![0u8; scanline_total * (header.height as usize)];
    let mut dst_pos = 0usize;
    let end_limit = bytes.len();

    if encoding == 0 {
        let needed = scanlines.len();
        if cursor + needed > end_limit {
            return Err(EngineError::Message("PCX 像素数据被截断".to_string()));
        }
        scanlines.copy_from_slice(&bytes[cursor..cursor + needed]);
    } else {
        while dst_pos < scanlines.len() {
            if cursor >= end_limit {
                return Err(EngineError::Message("PCX RLE 流提前结束".to_string()));
            }
            let byte = bytes[cursor];
            cursor += 1;
            if (byte & 0xC0) == 0xC0 {
                let count = usize::from(byte & 0x3F);
                if cursor >= end_limit {
                    return Err(EngineError::Message("PCX RLE 重复值缺失".to_string()));
                }
                let val = bytes[cursor];
                cursor += 1;
                let take = count.min(scanlines.len() - dst_pos);
                scanlines[dst_pos..dst_pos + take].fill(val);
                dst_pos += take;
            } else {
                scanlines[dst_pos] = byte;
                dst_pos += 1;
            }
        }
    }

    let mut image = RgbaImage::new(header.width, header.height);
    if nplanes == 3 {
        for row in 0..(header.height as usize) {
            let line_base = row * scanline_total;
            for col in 0..(header.width as usize) {
                let r = scanlines[line_base + col];
                let g = scanlines[line_base + bytes_per_line + col];
                let b = scanlines[line_base + bytes_per_line * 2 + col];
                image.put_pixel(col as u32, row as u32, Rgba([r, g, b, 255]));
            }
        }
    } else {
        // 8-bit 256 色：检查尾部 769 字节 0x0C + VGA 调色板；无则按灰度解释
        let vga_palette = if bytes.len() >= 128 + 769 && bytes[bytes.len() - 769] == 0x0C {
            Some(&bytes[bytes.len() - 768..])
        } else {
            None
        };
        for row in 0..(header.height as usize) {
            let line_base = row * scanline_total;
            for col in 0..(header.width as usize) {
                let idx = usize::from(scanlines[line_base + col]);
                let pixel = if let Some(pal) = vga_palette {
                    Rgba([pal[idx * 3], pal[idx * 3 + 1], pal[idx * 3 + 2], 255])
                } else {
                    Rgba([idx as u8, idx as u8, idx as u8, 255])
                };
                image.put_pixel(col as u32, row as u32, pixel);
            }
        }
    }
    Ok(image)
}

// ── 动图 GIF 多帧保动画缩放（纯 Rust） ──

/// 判断输入文件是否为多帧动画 GIF
pub(crate) fn is_animated_gif(path: &str) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(decoder) = GifDecoder::new(BufReader::new(file)) else {
        return false;
    };
    let mut frames = decoder.into_frames();
    frames.next().is_some() && frames.next().is_some()
}

/// 缩放多帧动图 GIF 并完整保留每一帧的时长与无限循环属性
pub(crate) fn resize_animated_gif(
    path: &str,
    target_width: i64,
    target_height: i64,
) -> Result<Vec<u8>, EngineError> {
    let file = File::open(path)
        .map_err(|io_err| EngineError::Message(format!("打开 GIF 失败: {io_err}")))?;
    let decoder = GifDecoder::new(BufReader::new(file))
        .map_err(|err| EngineError::Message(format!("解析动图 GIF 失败: {err}")))?;
    let raw_frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|err| EngineError::Message(format!("解码 GIF 帧失败: {err}")))?;
    if raw_frames.is_empty() {
        return Err(EngineError::Message("GIF 不包含任何画面帧".to_string()));
    }

    let mut resized_frames: Vec<Frame> = Vec::with_capacity(raw_frames.len());
    for frame in raw_frames {
        let delay: Delay = frame.delay();
        let rgba = frame.into_buffer();
        let (cur_w, cur_h) = (i64::from(rgba.width()), i64::from(rgba.height()));
        let out_frame = if (cur_w, cur_h) == (target_width, target_height) {
            rgba
        } else {
            geometry::resize(&rgba, target_width, target_height)?
        };
        resized_frames.push(Frame::from_parts(out_frame, 0, 0, delay));
    }

    let mut buffer = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(Cursor::new(&mut buffer), 10);
        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(|err| EngineError::Message(format!("写入 GIF 循环标记失败: {err}")))?;
        encoder
            .encode_frames(resized_frames)
            .map_err(|err| EngineError::Message(format!("编码动图 GIF 失败: {err}")))?;
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::codec;

    #[test]
    fn pcx_ico_and_tga_roundtrip_pure_rust() {
        let src = RgbaImage::from_fn(48, 36, |col, row| {
            Rgba([(col * 5) as u8, (row * 7) as u8, ((col + row) * 3) as u8, 255])
        });

        // PCX 编码 + 解码（像素逐字节一致）
        let pcx_bytes = encode_pcx(&src).expect("编码 PCX");
        let pcx_header = read_pcx_header(&pcx_bytes).expect("读 PCX 头");
        assert_eq!((pcx_header.width, pcx_header.height), (48, 36));
        let pcx_decoded = decode_pcx(&pcx_bytes).expect("解码 PCX");
        assert_eq!(pcx_decoded, src);

        // TGA 编码 + 解码（像素逐字节一致）
        let tga_bytes = codec::encode_image(&src, "tga", 92).expect("编码 TGA");
        let tga_header = read_tga_header(&tga_bytes).expect("读 TGA 头");
        assert_eq!((tga_header.width, tga_header.height), (48, 36));
        let tga_decoded = decode_tga(&tga_bytes).expect("解码 TGA");
        assert_eq!(tga_decoded, src);

        // ICO 编码 + 解码（读出最高分辨率帧）
        let ico_bytes = codec::encode_image(&src, "ico", 92).expect("编码 ICO");
        let ico_header = read_ico_header(&ico_bytes).expect("读 ICO 头");
        assert_eq!((ico_header.width, ico_header.height), (48, 48));
        let ico_decoded = decode_ico(&ico_bytes).expect("解码 ICO");
        assert_eq!(ico_decoded.dimensions(), (48, 48));
    }

    #[test]
    fn animated_gif_resize_preserves_multiple_frames() {
        let dir = std::env::temp_dir().join(format!("zpack-anim-gif-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");
        let src = dir.join("anim.gif");
        let f1 = Frame::from_parts(
            RgbaImage::from_pixel(40, 20, Rgba([255, 0, 0, 255])),
            0,
            0,
            Delay::from_numer_denom_ms(100, 1),
        );
        let f2 = Frame::from_parts(
            RgbaImage::from_pixel(40, 20, Rgba([0, 0, 255, 255])),
            0,
            0,
            Delay::from_numer_denom_ms(100, 1),
        );
        {
            let file = File::create(&src).expect("建 GIF");
            let mut enc = GifEncoder::new(file);
            enc.set_repeat(Repeat::Infinite).expect("repeat");
            enc.encode_frames([f1, f2]).expect("写帧");
        }
        let src_str = src.to_string_lossy().into_owned();
        assert!(is_animated_gif(&src_str));
        let resized_bytes = resize_animated_gif(&src_str, 20, 10).expect("缩放动图");
        let decoded = GifDecoder::new(Cursor::new(&resized_bytes)).expect("解回");
        let frames = decoded.into_frames().collect_frames().expect("收帧");
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].buffer().dimensions(), (20, 10));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
