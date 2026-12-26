//! 设计与开发类图片格式纯 Rust 编解码器（零新依赖）：
//! - **ICNS**（macOS 应用图标 `.icns`）：读最高分辨率层 + 多尺寸 Retina PNG-in-ICNS 写出
//! - **QOI**（Quite OK Image `.qoi`）：完整 QOI 1.0 规范无损读与写
//! - **PSD**（Adobe Photoshop `.psd` / `.psb`）：合成预览图层（Raw / PackBits RLE，灰度/RGB/CMYK，8/16 位）直读
//! - **PE Icon**（Windows `.exe / .dll`）：跨平台解析 PE32/PE32+ `.rsrc` 资源节提取高清应用图标
//! - **APNG & Animated WebP**：多帧 GIF → 纯 Rust APNG（`acTL/fcTL/fdAT`）与动画 WebP（`VP8X/ANIM/ANMF`）无损转换

use std::fs::File;
use std::io::{BufReader, Cursor};

use image::codecs::gif::GifDecoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{AnimationDecoder as _, ExtendedColorType, ImageEncoder as _, ImageFormat, ImageReader, Rgba, RgbaImage};

use crate::archive::EngineError;

use super::codec::{MAX_DECODE_PIXELS, fit_square_rgba, is_opaque};
use super::headers::ImageHeader;

/// Apple ICNS 标准尺寸与对应 OSType 标签（从小到大）
const ICNS_TIERS: [(u32, &[u8; 4]); 7] = [
    (16, b"icp4"),
    (32, b"icp5"),
    (64, b"icp6"),
    (128, b"ic07"),
    (256, b"ic08"),
    (512, b"ic09"),
    (1024, b"ic10"),
];

/// QOI 1.0 结尾 8 字节标记
const QOI_END_MARKER: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];

/// PNG 8 字节文件签名
const PNG_SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

fn check_dimensions(width: u32, height: u32) -> Result<(), EngineError> {
    if width == 0 || height == 0 {
        return Err(EngineError::Message("图片宽或高为 0".to_string()));
    }
    if (width as usize).saturating_mul(height as usize) > MAX_DECODE_PIXELS {
        return Err(EngineError::Message("图片尺寸超出安全解码内存上限".to_string()));
    }
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// 1. Apple ICNS 读与写
// ════════════════════════════════════════════════════════════════════════════

pub(crate) fn read_icns_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    let best = pick_best_icns_chunk(bytes)?;
    Ok(ImageHeader {
        width: best.side,
        height: best.side,
        color_model: "nrgba",
        orientation: 0,
    })
}

pub(crate) fn decode_icns(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let best = pick_best_icns_chunk(bytes).map_err(EngineError::Message)?;
    check_dimensions(best.side, best.side)?;
    if best.payload.starts_with(&PNG_SIGNATURE) {
        let reader = ImageReader::with_format(Cursor::new(best.payload), ImageFormat::Png);
        return reader
            .decode()
            .map(|img| img.into_rgba8())
            .map_err(|err| EngineError::Message(format!("解码 ICNS 内嵌 PNG 失败: {err}")));
    }
    // 兼容传统 24-bit PackBits RGB 块（is32/il32/ih32/it32）+ 可选 8-bit 蒙版（s8mk/l8mk/h8mk/t8mk）
    decode_legacy_icns_rgb(best.os_type, best.side, best.payload, best.alpha_mask)
}

struct IcnsCandidate<'a> {
    os_type: [u8; 4],
    side: u32,
    is_png: bool,
    payload: &'a [u8],
    alpha_mask: Option<&'a [u8]>,
}

fn pick_best_icns_chunk(bytes: &[u8]) -> Result<IcnsCandidate<'_>, String> {
    if bytes.len() < 8 || &bytes[..4] != b"icns" {
        return Err("不是有效的 Apple ICNS 文件".to_string());
    }
    let mut masks: Vec<([u8; 4], &[u8])> = Vec::new();
    let mut chunks: Vec<([u8; 4], &[u8])> = Vec::new();
    let mut pos = 8usize;
    while pos + 8 <= bytes.len() {
        let os_type = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
        let chunk_len =
            u32::from_be_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        if chunk_len < 8 || pos.saturating_add(chunk_len) > bytes.len() {
            break;
        }
        let payload = &bytes[pos + 8..pos + chunk_len];
        if matches!(&os_type, b"s8mk" | b"l8mk" | b"h8mk" | b"t8mk") {
            masks.push((os_type, payload));
        } else {
            chunks.push((os_type, payload));
        }
        pos += chunk_len;
    }

    let mut best: Option<IcnsCandidate<'_>> = None;
    for (os_type, payload) in chunks {
        let is_png = payload.starts_with(&PNG_SIGNATURE);
        let Some(side) = icns_ostype_side(&os_type, payload) else {
            continue;
        };
        // 暂跳过罕见的无 PNG JP2 块（除非没有其他块）
        if !is_png && !matches!(&os_type, b"is32" | b"il32" | b"ih32" | b"it32") {
            continue;
        }
        let mask_tag = match &os_type {
            b"is32" => Some(*b"s8mk"),
            b"il32" => Some(*b"l8mk"),
            b"ih32" => Some(*b"h8mk"),
            b"it32" => Some(*b"t8mk"),
            _ => None,
        };
        let alpha_mask = mask_tag.and_then(|wanted| {
            masks
                .iter()
                .find(|(tag, _)| *tag == wanted)
                .map(|(_, data)| *data)
        });
        let replace = match &best {
            None => true,
            Some(cur) => (is_png && !cur.is_png) || (is_png == cur.is_png && side >= cur.side),
        };
        if replace {
            best = Some(IcnsCandidate {
                os_type,
                side,
                is_png,
                payload,
                alpha_mask,
            });
        }
    }
    best.ok_or_else(|| "ICNS 文件中未找到可解码的 PNG 或 RGB 图标层".to_string())
}

fn icns_ostype_side(os_type: &[u8; 4], payload: &[u8]) -> Option<u32> {
    if payload.starts_with(&PNG_SIGNATURE) && payload.len() >= 24 && &payload[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
        if w > 0 {
            return Some(w);
        }
    }
    match os_type {
        b"icp4" | b"is32" => Some(16),
        b"icp5" | b"ic11" | b"il32" => Some(32),
        b"icp6" | b"ic12" => Some(64),
        b"ic07" | b"ih32" | b"it32" => Some(128),
        b"ic08" | b"ic13" => Some(256),
        b"ic09" | b"ic14" => Some(512),
        b"ic10" => Some(1024),
        _ => None,
    }
}

fn decode_legacy_icns_rgb(
    os_type: [u8; 4],
    side: u32,
    payload: &[u8],
    alpha_mask: Option<&[u8]>,
) -> Result<RgbaImage, EngineError> {
    let pixel_count = (side * side) as usize;
    // it32 在开头多带 4 字节零头
    let start = if &os_type == b"it32" && payload.len() >= 4 && payload[..4] == [0, 0, 0, 0] {
        4
    } else {
        0
    };
    let raw = &payload[start..];
    let mut channels = vec![0u8; pixel_count * 3];
    if raw.len() == pixel_count * 4 {
        for idx in 0..pixel_count {
            channels[idx] = raw[idx * 4 + 1];
            channels[pixel_count + idx] = raw[idx * 4 + 2];
            channels[pixel_count * 2 + idx] = raw[idx * 4 + 3];
        }
    } else {
        let mut src_idx = 0usize;
        let mut dst_idx = 0usize;
        while dst_idx < channels.len() && src_idx < raw.len() {
            let ctrl = raw[src_idx];
            src_idx += 1;
            if ctrl < 0x80 {
                let literal_len = usize::from(ctrl) + 1;
                let take = literal_len
                    .min(raw.len().saturating_sub(src_idx))
                    .min(channels.len() - dst_idx);
                channels[dst_idx..dst_idx + take].copy_from_slice(&raw[src_idx..src_idx + take]);
                src_idx += take;
                dst_idx += take;
            } else {
                let repeat_len = usize::from(ctrl) - 125;
                let Some(&val) = raw.get(src_idx) else {
                    break;
                };
                src_idx += 1;
                let take = repeat_len.min(channels.len() - dst_idx);
                channels[dst_idx..dst_idx + take].fill(val);
                dst_idx += take;
            }
        }
    }

    let mut img = RgbaImage::new(side, side);
    for idx in 0..pixel_count {
        let r = channels[idx];
        let g = channels[pixel_count + idx];
        let b = channels[pixel_count * 2 + idx];
        let a = alpha_mask
            .and_then(|mask| mask.get(idx).copied())
            .unwrap_or(255);
        img.put_pixel((idx as u32) % side, (idx as u32) / side, Rgba([r, g, b, a]));
    }
    Ok(img)
}

/// 编码多尺寸 Retina Apple `.icns` 图标包（PNG-in-ICNS）
pub(crate) fn encode_icns(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    let (src_w, src_h) = pixels.dimensions();
    if src_w == 0 || src_h == 0 {
        return Err(EngineError::Message("编码 icns 失败: 图片尺寸为空".to_string()));
    }
    let max_side = src_w.max(src_h);
    let mut selected: Vec<(u32, &[u8; 4])> = ICNS_TIERS
        .iter()
        .copied()
        .filter(|(side, _)| *side <= max_side || *side <= 256)
        .collect();
    if selected.is_empty() {
        selected.push((256, b"ic08"));
    }

    let mut chunks_buf = Vec::new();
    for (side, tag) in selected {
        let square = fit_square_rgba(pixels, side);
        let mut png_bytes = Vec::new();
        PngEncoder::new_with_quality(&mut png_bytes, CompressionType::Best, FilterType::Adaptive)
            .write_image(square.as_raw(), side, side, ExtendedColorType::Rgba8)
            .map_err(|err| EngineError::Message(format!("编码 icns PNG 层失败: {err}")))?;
        let chunk_len = 8u32.saturating_add(png_bytes.len() as u32);
        chunks_buf.extend_from_slice(tag);
        chunks_buf.extend_from_slice(&chunk_len.to_be_bytes());
        chunks_buf.extend_from_slice(&png_bytes);
    }

    let total_len = 8u32.saturating_add(chunks_buf.len() as u32);
    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&chunks_buf);
    Ok(out)
}

// ════════════════════════════════════════════════════════════════════════════
// 2. Quite OK Image (QOI 1.0) 读与写
// ════════════════════════════════════════════════════════════════════════════

pub(crate) fn read_qoi_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    if bytes.len() < 14 || &bytes[..4] != b"qoif" {
        return Err("不是有效的 QOI 文件".to_string());
    }
    let width = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let height = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let channels = bytes[12];
    if width == 0 || height == 0 || !matches!(channels, 3 | 4) {
        return Err("QOI 头部参数非法".to_string());
    }
    Ok(ImageHeader {
        width,
        height,
        color_model: if channels == 4 { "nrgba" } else { "rgba" },
        orientation: 0,
    })
}

pub(crate) fn decode_qoi(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let header = read_qoi_header(bytes).map_err(EngineError::Message)?;
    check_dimensions(header.width, header.height)?;
    if bytes.len() < 22 {
        return Err(EngineError::Message("QOI 数据被截断".to_string()));
    }

    let total_pixels = (header.width as usize) * (header.height as usize);
    let mut raw_rgba = Vec::with_capacity(total_pixels * 4);
    let mut index = [[0u8; 4]; 64];
    let mut px = [0u8, 0u8, 0u8, 255u8];
    let mut run = 0usize;
    let mut cursor = 14usize;
    let limit = bytes.len() - 8;

    for _ in 0..total_pixels {
        if run > 0 {
            run -= 1;
        } else if cursor < limit {
            let b1 = bytes[cursor];
            cursor += 1;
            if b1 == 0xFE {
                // QOI_OP_RGB
                if cursor + 3 > bytes.len() {
                    return Err(EngineError::Message("QOI RGB 块被截断".to_string()));
                }
                px[0] = bytes[cursor];
                px[1] = bytes[cursor + 1];
                px[2] = bytes[cursor + 2];
                cursor += 3;
            } else if b1 == 0xFF {
                // QOI_OP_RGBA
                if cursor + 4 > bytes.len() {
                    return Err(EngineError::Message("QOI RGBA 块被截断".to_string()));
                }
                px[0] = bytes[cursor];
                px[1] = bytes[cursor + 1];
                px[2] = bytes[cursor + 2];
                px[3] = bytes[cursor + 3];
                cursor += 4;
            } else {
                match b1 & 0xC0 {
                    0x00 => {
                        // QOI_OP_INDEX
                        px = index[usize::from(b1 & 0x3F)];
                    }
                    0x40 => {
                        // QOI_OP_DIFF
                        px[0] = px[0].wrapping_add(((b1 >> 4) & 0x03).wrapping_sub(2));
                        px[1] = px[1].wrapping_add(((b1 >> 2) & 0x03).wrapping_sub(2));
                        px[2] = px[2].wrapping_add((b1 & 0x03).wrapping_sub(2));
                    }
                    0x80 => {
                        // QOI_OP_LUMA
                        let Some(&b2) = bytes.get(cursor) else {
                            return Err(EngineError::Message("QOI LUMA 块被截断".to_string()));
                        };
                        cursor += 1;
                        let vg = (b1 & 0x3F).wrapping_sub(32);
                        px[0] = px[0].wrapping_add(vg.wrapping_sub(8).wrapping_add((b2 >> 4) & 0x0F));
                        px[1] = px[1].wrapping_add(vg);
                        px[2] = px[2].wrapping_add(vg.wrapping_sub(8).wrapping_add(b2 & 0x0F));
                    }
                    _ => {
                        // QOI_OP_RUN
                        run = usize::from(b1 & 0x3F);
                    }
                }
            }
            index[qoi_hash(px)] = px;
        }
        raw_rgba.extend_from_slice(&px);
    }

    RgbaImage::from_raw(header.width, header.height, raw_rgba)
        .ok_or_else(|| EngineError::Message("QOI 像素缓冲长度异常".to_string()))
}

pub(crate) fn encode_qoi(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    let (width, height) = pixels.dimensions();
    if width == 0 || height == 0 {
        return Err(EngineError::Message("编码 qoi 失败: 图片尺寸为空".to_string()));
    }
    let channels: u8 = if is_opaque(pixels) { 3 } else { 4 };
    let total_pixels = (width as usize) * (height as usize);
    let mut out = Vec::with_capacity(14 + total_pixels * 2 + 8);
    out.extend_from_slice(b"qoif");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.push(channels);
    out.push(0); // sRGB with linear alpha

    let mut index = [[0u8; 4]; 64];
    let mut prev = [0u8, 0u8, 0u8, 255u8];
    let mut run = 0u8;

    for (pix_idx, rgba) in pixels.pixels().enumerate() {
        let px = rgba.0;
        let is_last = pix_idx + 1 == total_pixels;
        if px == prev {
            run += 1;
            if run == 62 || is_last {
                out.push(0xC0 | (run - 1));
                run = 0;
            }
            continue;
        }
        if run > 0 {
            out.push(0xC0 | (run - 1));
            run = 0;
        }
        let hash = qoi_hash(px);
        if index[hash] == px {
            out.push(hash as u8);
        } else {
            index[hash] = px;
            if px[3] == prev[3] {
                let vr = (px[0] as i16) - (prev[0] as i16);
                let vg = (px[1] as i16) - (prev[1] as i16);
                let vb = (px[2] as i16) - (prev[2] as i16);
                let vg_r = vr - vg;
                let vg_b = vb - vg;
                if (-2..=1).contains(&vr) && (-2..=1).contains(&vg) && (-2..=1).contains(&vb) {
                    out.push(
                        0x40 | (((vr + 2) as u8) << 4)
                            | (((vg + 2) as u8) << 2)
                            | ((vb + 2) as u8),
                    );
                } else if (-8..=7).contains(&vg_r)
                    && (-32..=31).contains(&vg)
                    && (-8..=7).contains(&vg_b)
                {
                    out.push(0x80 | ((vg + 32) as u8));
                    out.push((((vg_r + 8) as u8) << 4) | ((vg_b + 8) as u8));
                } else {
                    out.extend_from_slice(&[0xFE, px[0], px[1], px[2]]);
                }
            } else {
                out.extend_from_slice(&[0xFF, px[0], px[1], px[2], px[3]]);
            }
        }
        prev = px;
    }

    out.extend_from_slice(&QOI_END_MARKER);
    Ok(out)
}

fn qoi_hash(px: [u8; 4]) -> usize {
    usize::from(
        px[0]
            .wrapping_mul(3)
            .wrapping_add(px[1].wrapping_mul(5))
            .wrapping_add(px[2].wrapping_mul(7))
            .wrapping_add(px[3].wrapping_mul(11)),
    ) % 64
}

// ════════════════════════════════════════════════════════════════════════════
// 3. Adobe Photoshop PSD / PSB 合成图层读取
// ════════════════════════════════════════════════════════════════════════════

struct PsdHeaderInfo {
    is_psb: bool,
    channels: u16,
    height: u32,
    width: u32,
    depth: u16,
    color_mode: u16,
}

fn parse_psd_header(bytes: &[u8]) -> Result<PsdHeaderInfo, String> {
    if bytes.len() < 26 || &bytes[..4] != b"8BPS" {
        return Err("不是有效的 Photoshop PSD/PSB 文件".to_string());
    }
    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    if version != 1 && version != 2 {
        return Err(format!("不支持的 PSD 版本号: {version}"));
    }
    let channels = u16::from_be_bytes([bytes[12], bytes[13]]);
    let height = u32::from_be_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let width = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let depth = u16::from_be_bytes([bytes[22], bytes[23]]);
    let color_mode = u16::from_be_bytes([bytes[24], bytes[25]]);
    if width == 0 || height == 0 || channels == 0 || channels > 56 {
        return Err("PSD 尺寸或通道数非法".to_string());
    }
    Ok(PsdHeaderInfo {
        is_psb: version == 2,
        channels,
        height,
        width,
        depth,
        color_mode,
    })
}

pub(crate) fn read_psd_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    let info = parse_psd_header(bytes)?;
    let color_model = match info.color_mode {
        1 => "gray",
        4 => "cmyk",
        _ if info.channels >= 4 => "nrgba",
        _ => "rgba",
    };
    Ok(ImageHeader {
        width: info.width,
        height: info.height,
        color_model,
        orientation: 0,
    })
}

pub(crate) fn decode_psd(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let info = parse_psd_header(bytes).map_err(EngineError::Message)?;
    check_dimensions(info.width, info.height)?;
    if !matches!(info.depth, 8 | 16) {
        return Err(EngineError::Message(format!(
            "暂不支持 {} 位深度的 PSD（支持 8 / 16 位）",
            info.depth
        )));
    }
    if !matches!(info.color_mode, 1 | 3 | 4) {
        return Err(EngineError::Message(format!(
            "暂不支持色彩模式 {} 的 PSD（支持灰度 / RGB / CMYK）",
            info.color_mode
        )));
    }

    let mut pos = 26usize;
    // Section 2: Color Mode Data (4-byte len)
    pos = skip_u32_section(bytes, pos)?;
    // Section 3: Image Resources (4-byte len)
    pos = skip_u32_section(bytes, pos)?;
    // Section 4: Layer & Mask Info (4-byte len on PSD, 8-byte len on PSB)
    pos = if info.is_psb {
        skip_u64_section(bytes, pos)?
    } else {
        skip_u32_section(bytes, pos)?
    };

    if pos + 2 > bytes.len() {
        return Err(EngineError::Message(
            "PSD 缺少尾部合成预览数据（保存 PSD 时请开启“最大兼容性”）".to_string(),
        ));
    }
    let compression = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
    pos += 2;

    let width = info.width as usize;
    let height = info.height as usize;
    let pixel_count = width * height;
    let sample_bytes = usize::from(info.depth / 8);
    let row_bytes = width * sample_bytes;
    let needed_channels = match info.color_mode {
        1 => usize::from(info.channels).min(2),
        3 => usize::from(info.channels).min(4),
        4 => usize::from(info.channels).min(5),
        _ => 3,
    };
    let total_channels = usize::from(info.channels);

    let mut planes: Vec<Vec<u8>> = vec![vec![0u8; pixel_count]; needed_channels];

    match compression {
        0 => {
            // Raw uncompressed planar data
            for plane in planes.iter_mut().take(needed_channels) {
                let plane_bytes = pixel_count * sample_bytes;
                let slice = bytes
                    .get(pos..pos.saturating_add(plane_bytes))
                    .ok_or_else(|| EngineError::Message("PSD 合成像素数据被截断".to_string()))?;
                pos += plane_bytes;
                extract_8bit_plane(slice, sample_bytes, plane);
            }
        }
        1 => {
            // PackBits RLE：先跳过所有通道每行的字节计数表（PSD = u16，PSB = u32）
            let count_entry_size = if info.is_psb { 4usize } else { 2usize };
            let counts_total = total_channels
                .saturating_mul(height)
                .saturating_mul(count_entry_size);
            let counts_slice = bytes
                .get(pos..pos.saturating_add(counts_total))
                .ok_or_else(|| EngineError::Message("PSD RLE 行表被截断".to_string()))?;
            pos += counts_total;

            let mut row_buf = vec![0u8; row_bytes];
            for (ch_idx, plane) in planes.iter_mut().enumerate().take(needed_channels) {
                for row_idx in 0..height {
                    let count_idx = (ch_idx * height + row_idx) * count_entry_size;
                    let packed_len = if info.is_psb {
                        u32::from_be_bytes([
                            counts_slice[count_idx],
                            counts_slice[count_idx + 1],
                            counts_slice[count_idx + 2],
                            counts_slice[count_idx + 3],
                        ]) as usize
                    } else {
                        usize::from(u16::from_be_bytes([
                            counts_slice[count_idx],
                            counts_slice[count_idx + 1],
                        ]))
                    };
                    let packed_row = bytes
                        .get(pos..pos.saturating_add(packed_len))
                        .ok_or_else(|| EngineError::Message("PSD RLE 扫描行被截断".to_string()))?;
                    pos += packed_len;
                    decode_packbits_row(packed_row, &mut row_buf);
                    let dst_start = row_idx * width;
                    extract_8bit_plane(&row_buf, sample_bytes, &mut plane[dst_start..dst_start + width]);
                }
            }
        }
        other => {
            return Err(EngineError::Message(format!(
                "暂不支持 ZIP 预测压缩（type={other}）的 PSD"
            )));
        }
    }

    let mut img = RgbaImage::new(info.width, info.height);
    for idx in 0..pixel_count {
        let rgba = match info.color_mode {
            1 => {
                let g = planes[0][idx];
                let a = planes.get(1).map_or(255, |p| p[idx]);
                Rgba([g, g, g, a])
            }
            4 => {
                // PSD CMYK 存储为反相油墨值（255 = 无油墨，0 = 100% 油墨）
                let c = u16::from(planes[0][idx]);
                let m = u16::from(planes.get(1).map_or(255, |p| p[idx]));
                let y = u16::from(planes.get(2).map_or(255, |p| p[idx]));
                let k = u16::from(planes.get(3).map_or(255, |p| p[idx]));
                let a = planes.get(4).map_or(255, |p| p[idx]);
                let r = ((c * k + 127) / 255) as u8;
                let g = ((m * k + 127) / 255) as u8;
                let b = ((y * k + 127) / 255) as u8;
                Rgba([r, g, b, a])
            }
            _ => {
                let r = planes[0][idx];
                let g = planes.get(1).map_or(r, |p| p[idx]);
                let b = planes.get(2).map_or(r, |p| p[idx]);
                let a = planes.get(3).map_or(255, |p| p[idx]);
                Rgba([r, g, b, a])
            }
        };
        img.put_pixel((idx % width) as u32, (idx / width) as u32, rgba);
    }
    Ok(img)
}

fn skip_u32_section(bytes: &[u8], pos: usize) -> Result<usize, EngineError> {
    let slice = bytes
        .get(pos..pos + 4)
        .ok_or_else(|| EngineError::Message("PSD 段头部被截断".to_string()))?;
    let len = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
    let next = pos.saturating_add(4).saturating_add(len);
    if next > bytes.len() {
        return Err(EngineError::Message("PSD 段长度越界".to_string()));
    }
    Ok(next)
}

fn skip_u64_section(bytes: &[u8], pos: usize) -> Result<usize, EngineError> {
    let slice = bytes
        .get(pos..pos + 8)
        .ok_or_else(|| EngineError::Message("PSB 段头部被截断".to_string()))?;
    let len = u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]) as usize;
    let next = pos.saturating_add(8).saturating_add(len);
    if next > bytes.len() {
        return Err(EngineError::Message("PSB 段长度越界".to_string()));
    }
    Ok(next)
}

fn extract_8bit_plane(src: &[u8], sample_bytes: usize, dst: &mut [u8]) {
    if sample_bytes == 1 {
        let len = src.len().min(dst.len());
        dst[..len].copy_from_slice(&src[..len]);
    } else {
        for (idx, chunk) in src.as_chunks::<2>().0.iter().take(dst.len()).enumerate() {
            dst[idx] = chunk[0];
        }
    }
}

fn decode_packbits_row(packed: &[u8], dst: &mut [u8]) {
    dst.fill(0);
    let mut src_idx = 0usize;
    let mut dst_idx = 0usize;
    while src_idx < packed.len() && dst_idx < dst.len() {
        let header = packed[src_idx] as i8;
        src_idx += 1;
        if header >= 0 {
            let count = (header as usize) + 1;
            let take = count
                .min(packed.len().saturating_sub(src_idx))
                .min(dst.len() - dst_idx);
            dst[dst_idx..dst_idx + take].copy_from_slice(&packed[src_idx..src_idx + take]);
            src_idx += take;
            dst_idx += take;
        } else if header != -128 {
            let count = ((-i16::from(header)) as usize) + 1;
            let Some(&val) = packed.get(src_idx) else {
                break;
            };
            src_idx += 1;
            let take = count.min(dst.len() - dst_idx);
            dst[dst_idx..dst_idx + take].fill(val);
            dst_idx += take;
        }
    }
}

// ════════════════════════════════════════════════════════════════════════════
// 4. Windows PE (.exe / .dll) 资源图标跨平台提取
// ════════════════════════════════════════════════════════════════════════════

pub(crate) fn read_pe_icon_header(bytes: &[u8]) -> Result<ImageHeader, String> {
    let ico_bytes = extract_ico_from_pe(bytes)?;
    super::extra_codecs::read_extra_header(&ico_bytes, super::extra_codecs::ExtraInputFormat::Ico)
}

pub(crate) fn decode_pe_icon(bytes: &[u8]) -> Result<RgbaImage, EngineError> {
    let ico_bytes = extract_ico_from_pe(bytes).map_err(EngineError::Message)?;
    super::extra_codecs::decode_extra(&ico_bytes, super::extra_codecs::ExtraInputFormat::Ico)
}

/// 从 PE32 / PE32+ 可执行文件中提取首个 `RT_GROUP_ICON` 对应的完整 `.ico` 字节流
pub(crate) fn extract_ico_from_pe(pe: &[u8]) -> Result<Vec<u8>, String> {
    if pe.len() < 0x40 || &pe[..2] != b"MZ" {
        return Err("不是有效的 Windows PE (.exe/.dll) 文件".to_string());
    }
    let pe_off = u32::from_le_bytes([pe[0x3C], pe[0x3D], pe[0x3E], pe[0x3F]]) as usize;
    if pe_off.saturating_add(24) > pe.len() || &pe[pe_off..pe_off + 4] != b"PE\0\0" {
        return Err("PE 签名缺失".to_string());
    }
    let num_sections = usize::from(u16::from_le_bytes([pe[pe_off + 6], pe[pe_off + 7]]));
    let opt_hdr_size = usize::from(u16::from_le_bytes([pe[pe_off + 20], pe[pe_off + 21]]));
    let opt_off = pe_off + 24;
    if opt_off.saturating_add(opt_hdr_size) > pe.len() || opt_hdr_size < 96 {
        return Err("PE 可选头不完整".to_string());
    }
    let opt_magic = u16::from_le_bytes([pe[opt_off], pe[opt_off + 1]]);
    let rsrc_dd_off = match opt_magic {
        0x10B => opt_off + 96 + 2 * 8,  // PE32 DataDirectory[2] = Resource Table
        0x20B => opt_off + 112 + 2 * 8, // PE32+ DataDirectory[2]
        _ => return Err("未知的 PE OptionalHeader 魔数".to_string()),
    };
    if rsrc_dd_off + 8 > pe.len() {
        return Err("PE 数据目录越界".to_string());
    }
    let rsrc_rva = u32::from_le_bytes([
        pe[rsrc_dd_off],
        pe[rsrc_dd_off + 1],
        pe[rsrc_dd_off + 2],
        pe[rsrc_dd_off + 3],
    ]);
    if rsrc_rva == 0 {
        return Err("该 EXE / DLL 不包含资源表（无内嵌应用图标）".to_string());
    }

    let sec_base = opt_off + opt_hdr_size;
    let mut sections: Vec<(u32, u32, usize, usize)> = Vec::new();
    for idx in 0..num_sections.min(96) {
        let s_off = sec_base + idx * 40;
        if s_off + 40 > pe.len() {
            break;
        }
        let virt_size = u32::from_le_bytes([pe[s_off + 8], pe[s_off + 9], pe[s_off + 10], pe[s_off + 11]]);
        let virt_addr = u32::from_le_bytes([pe[s_off + 12], pe[s_off + 13], pe[s_off + 14], pe[s_off + 15]]);
        let raw_size = u32::from_le_bytes([pe[s_off + 16], pe[s_off + 17], pe[s_off + 18], pe[s_off + 19]]) as usize;
        let raw_ptr = u32::from_le_bytes([pe[s_off + 20], pe[s_off + 21], pe[s_off + 22], pe[s_off + 23]]) as usize;
        sections.push((virt_addr, virt_size.max(raw_size as u32), raw_ptr, raw_size));
    }

    let rva_to_slice = |rva: u32, len: usize| -> Option<&[u8]> {
        for &(va, vs, raw_ptr, raw_size) in &sections {
            if rva >= va && rva < va.saturating_add(vs) {
                let delta = (rva - va) as usize;
                if delta.saturating_add(len) <= raw_size {
                    return pe.get(raw_ptr.saturating_add(delta)..raw_ptr + delta + len);
                }
            }
        }
        None
    };

    let rsrc_root_off = sections
        .iter()
        .find_map(|&(va, vs, raw_ptr, _)| {
            (rva_rva_in(rsrc_rva, va, vs)).then(|| raw_ptr + (rsrc_rva - va) as usize)
        })
        .ok_or_else(|| "无法定位 PE .rsrc 节".to_string())?;

    // RT_ICON = 3, RT_GROUP_ICON = 14
    let icons_map = collect_pe_resource_leaves(pe, rsrc_root_off, 3, &rva_to_slice);
    let groups = collect_pe_resource_leaves(pe, rsrc_root_off, 14, &rva_to_slice);
    let Some((_, group_bytes)) = groups.first() else {
        return Err("该 EXE / DLL 中未找到 RT_GROUP_ICON 应用图标资源".to_string());
    };
    if group_bytes.len() < 6 {
        return Err("PE 图标组头部损坏".to_string());
    }
    let count = usize::from(u16::from_le_bytes([group_bytes[4], group_bytes[5]]));
    if count == 0 || group_bytes.len() < 6 + count * 14 {
        return Err("PE 图标组目录不完整".to_string());
    }

    let mut matched_frames: Vec<(&[u8], &[u8])> = Vec::new();
    for idx in 0..count {
        let g_entry = &group_bytes[6 + idx * 14..6 + (idx + 1) * 14];
        let icon_id = u32::from(u16::from_le_bytes([g_entry[12], g_entry[13]]));
        if let Some((_, payload)) = icons_map.iter().find(|(id, _)| *id == icon_id) {
            matched_frames.push((&g_entry[..12], *payload));
        }
    }
    if matched_frames.is_empty() {
        return Err("PE 图标组引用的 RT_ICON 数据缺失".to_string());
    }

    let ico_count = matched_frames.len() as u16;
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&ico_count.to_le_bytes());
    let mut data_off = (6 + matched_frames.len() * 16) as u32;
    for (grp_prefix, payload) in &matched_frames {
        ico.extend_from_slice(&grp_prefix[..8]);
        let size_u32 = payload.len() as u32;
        ico.extend_from_slice(&size_u32.to_le_bytes());
        ico.extend_from_slice(&data_off.to_le_bytes());
        data_off = data_off.saturating_add(size_u32);
    }
    for (_, payload) in &matched_frames {
        ico.extend_from_slice(payload);
    }
    Ok(ico)
}

fn rva_rva_in(rva: u32, va: u32, vs: u32) -> bool {
    rva >= va && rva < va.saturating_add(vs)
}

fn collect_pe_resource_leaves<'a>(
    pe: &'a [u8],
    rsrc_base: usize,
    wanted_type_id: u32,
    rva_to_slice: &dyn Fn(u32, usize) -> Option<&'a [u8]>,
) -> Vec<(u32, &'a [u8])> {
    let mut out = Vec::new();
    let Some(type_entries) = read_pe_res_dir(pe, rsrc_base, rsrc_base) else {
        return out;
    };
    for (type_id, is_dir_l1, off_l1) in type_entries {
        if type_id != Some(wanted_type_id) || !is_dir_l1 {
            continue;
        }
        let Some(name_entries) = read_pe_res_dir(pe, rsrc_base, rsrc_base + off_l1) else {
            continue;
        };
        for (res_id, is_dir_l2, off_l2) in name_entries {
            if !is_dir_l2 {
                continue;
            }
            let Some(lang_entries) = read_pe_res_dir(pe, rsrc_base, rsrc_base + off_l2) else {
                continue;
            };
            if let Some((_, false, data_entry_off)) = lang_entries.first() {
                let de_pos = rsrc_base + *data_entry_off;
                if let Some(de) = pe.get(de_pos..de_pos + 16) {
                    let data_rva = u32::from_le_bytes([de[0], de[1], de[2], de[3]]);
                    let data_size = u32::from_le_bytes([de[4], de[5], de[6], de[7]]) as usize;
                    if let Some(payload) = rva_to_slice(data_rva, data_size) {
                        out.push((res_id.unwrap_or(0), payload));
                    }
                }
            }
        }
    }
    out
}

fn read_pe_res_dir(
    pe: &[u8],
    rsrc_base: usize,
    dir_pos: usize,
) -> Option<Vec<(Option<u32>, bool, usize)>> {
    let hdr = pe.get(dir_pos..dir_pos + 16)?;
    let named = usize::from(u16::from_le_bytes([hdr[12], hdr[13]]));
    let id_count = usize::from(u16::from_le_bytes([hdr[14], hdr[15]]));
    let total = named.saturating_add(id_count).min(512);
    let mut list = Vec::with_capacity(total);
    for idx in 0..total {
        let e_pos = dir_pos + 16 + idx * 8;
        let ent = pe.get(e_pos..e_pos + 8)?;
        let raw_name = u32::from_le_bytes([ent[0], ent[1], ent[2], ent[3]]);
        let raw_off = u32::from_le_bytes([ent[4], ent[5], ent[6], ent[7]]);
        let id = ((raw_name & 0x8000_0000) == 0).then_some(raw_name & 0xFFFF);
        let is_dir = (raw_off & 0x8000_0000) != 0;
        let rel_off = (raw_off & 0x7FFF_FFFF) as usize;
        if rsrc_base.saturating_add(rel_off) < pe.len() {
            list.push((id, is_dir, rel_off));
        }
    }
    Some(list)
}

// ════════════════════════════════════════════════════════════════════════════
// 5. 多帧动图纯 Rust 导出：APNG (acTL/fcTL/fdAT) 与 Animated WebP (VP8X/ANIM/ANMF)
// ════════════════════════════════════════════════════════════════════════════

/// 将单张静态图写出为带 `acTL` 的单帧 APNG
pub(crate) fn encode_apng_single(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    encode_apng_frames(&[(pixels.clone(), 100)])
}

/// 将多帧 GIF 无损转换为纯 Rust **APNG**（保留每帧时长与无限循环）
pub(crate) fn convert_gif_to_apng(path: &str) -> Result<Vec<u8>, EngineError> {
    let frames = decode_gif_rgba_frames(path)?;
    encode_apng_frames(&frames)
}

/// 将多帧 GIF 无损转换为纯 Rust **Animated WebP**（`VP8X` + `ANIM` + `ANMF` 包裹无损 `VP8L`）
pub(crate) fn convert_gif_to_animated_webp(path: &str) -> Result<Vec<u8>, EngineError> {
    let frames = decode_gif_rgba_frames(path)?;
    encode_animated_webp_frames(&frames)
}

fn decode_gif_rgba_frames(path: &str) -> Result<Vec<(RgbaImage, u32)>, EngineError> {
    let file = File::open(path)
        .map_err(|err| EngineError::Message(format!("打开动图 GIF 失败: {err}")))?;
    let decoder = GifDecoder::new(BufReader::new(file))
        .map_err(|err| EngineError::Message(format!("解析动图 GIF 失败: {err}")))?;
    let raw_frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|err| EngineError::Message(format!("解码 GIF 动画帧失败: {err}")))?;
    if raw_frames.is_empty() {
        return Err(EngineError::Message("GIF 不含任何动画帧".to_string()));
    }
    let mut out = Vec::with_capacity(raw_frames.len());
    for frame in raw_frames {
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = numer.checked_div(denom).map_or(100, |ms| ms.max(10));
        out.push((frame.into_buffer(), delay_ms));
    }
    Ok(out)
}

pub(crate) fn encode_apng_frames(frames: &[(RgbaImage, u32)]) -> Result<Vec<u8>, EngineError> {
    let Some((first_img, _)) = frames.first() else {
        return Err(EngineError::Message("APNG 帧列表为空".to_string()));
    };
    let (width, height) = first_img.dimensions();
    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);

    // IHDR (color_type = 6 RGBA, bit_depth = 8)
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // acTL (num_frames, num_plays = 0 infinite)
    let mut actl = Vec::with_capacity(8);
    actl.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    actl.extend_from_slice(&0u32.to_be_bytes());
    write_png_chunk(&mut out, b"acTL", &actl);

    let mut seq_num = 0u32;
    for (frame_idx, (img, delay_ms)) in frames.iter().enumerate() {
        let normalized = if img.dimensions() == (width, height) {
            img.clone()
        } else {
            image::imageops::resize(img, width, height, image::imageops::FilterType::Lanczos3)
        };

        // fcTL
        let mut fctl = Vec::with_capacity(26);
        fctl.extend_from_slice(&seq_num.to_be_bytes());
        seq_num += 1;
        fctl.extend_from_slice(&width.to_be_bytes());
        fctl.extend_from_slice(&height.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes()); // x_offset
        fctl.extend_from_slice(&0u32.to_be_bytes()); // y_offset
        fctl.extend_from_slice(&((*delay_ms).min(65535) as u16).to_be_bytes());
        fctl.extend_from_slice(&1000u16.to_be_bytes()); // delay_den = 1000 (ms)
        fctl.push(1); // APNG_DISPOSE_OP_BACKGROUND
        fctl.push(0); // APNG_BLEND_OP_SOURCE
        write_png_chunk(&mut out, b"fcTL", &fctl);

        let idat_payloads = extract_png_idat_chunks(&normalized)?;
        if frame_idx == 0 {
            for payload in idat_payloads {
                write_png_chunk(&mut out, b"IDAT", &payload);
            }
        } else {
            for payload in idat_payloads {
                let mut fdat = Vec::with_capacity(4 + payload.len());
                fdat.extend_from_slice(&seq_num.to_be_bytes());
                seq_num += 1;
                fdat.extend_from_slice(&payload);
                write_png_chunk(&mut out, b"fdAT", &fdat);
            }
        }
    }

    write_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn extract_png_idat_chunks(img: &RgbaImage) -> Result<Vec<Vec<u8>>, EngineError> {
    let (w, h) = img.dimensions();
    let mut single_png = Vec::new();
    PngEncoder::new_with_quality(&mut single_png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
        .map_err(|err| EngineError::Message(format!("编码 APNG 帧失败: {err}")))?;

    let mut chunks = Vec::new();
    let mut pos = 8usize;
    while pos + 12 <= single_png.len() {
        let len = u32::from_be_bytes([
            single_png[pos],
            single_png[pos + 1],
            single_png[pos + 2],
            single_png[pos + 3],
        ]) as usize;
        let tag = &single_png[pos + 4..pos + 8];
        let data_end = pos + 8 + len;
        if data_end + 4 > single_png.len() {
            break;
        }
        if tag == b"IDAT" {
            chunks.push(single_png[pos + 8..data_end].to_vec());
        }
        pos = data_end + 4;
    }
    Ok(chunks)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(chunk_type);
    hasher.update(data);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
}

pub(crate) fn encode_animated_webp_frames(
    frames: &[(RgbaImage, u32)],
) -> Result<Vec<u8>, EngineError> {
    let Some((first_img, _)) = frames.first() else {
        return Err(EngineError::Message("动画 WebP 帧列表为空".to_string()));
    };
    let (width, height) = first_img.dimensions();
    if width > 16383 || height > 16383 {
        return Err(EngineError::Message(
            "动画 WebP 画布宽高上限为 16383 像素".to_string(),
        ));
    }

    let mut body = Vec::new();
    // VP8X chunk (flags: Animation 0x02 | Alpha 0x10 = 0x12)
    let mut vp8x = [0u8; 10];
    vp8x[0] = 0x12;
    write_le_u24(&mut vp8x[4..7], width - 1);
    write_le_u24(&mut vp8x[7..10], height - 1);
    write_riff_chunk(&mut body, b"VP8X", &vp8x);

    // ANIM chunk (background BGRA = 0, loop_count = 0 infinite)
    write_riff_chunk(&mut body, b"ANIM", &[0, 0, 0, 0, 0, 0]);

    for (img, delay_ms) in frames {
        let normalized = if img.dimensions() == (width, height) {
            img.clone()
        } else {
            image::imageops::resize(img, width, height, image::imageops::FilterType::Lanczos3)
        };
        let mut single_webp = Vec::new();
        WebPEncoder::new_lossless(&mut single_webp)
            .write_image(normalized.as_raw(), width, height, ExtendedColorType::Rgba8)
            .map_err(|err| EngineError::Message(format!("编码动画 WebP 帧失败: {err}")))?;
        if single_webp.len() < 12 || &single_webp[..4] != b"RIFF" {
            return Err(EngineError::Message("单帧 WebP 容器异常".to_string()));
        }
        let vp8l_subchunk = &single_webp[12..];

        let mut anmf = Vec::with_capacity(16 + vp8l_subchunk.len());
        anmf.extend_from_slice(&[0u8; 6]); // frame X=0, Y=0 (u24 * 2)
        let mut whd = [0u8; 9];
        write_le_u24(&mut whd[0..3], width - 1);
        write_le_u24(&mut whd[3..6], height - 1);
        write_le_u24(&mut whd[6..9], (*delay_ms).min(0xFF_FFFF));
        anmf.extend_from_slice(&whd);
        anmf.push(0x02 | 0x01); // dispose to background (bit 0) + do not alpha-blend over prev (bit 1)
        anmf.extend_from_slice(vp8l_subchunk);
        write_riff_chunk(&mut body, b"ANMF", &anmf);
    }

    let riff_size = (4 + body.len()) as u32;
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Ok(out)
}

fn write_le_u24(dst: &mut [u8], val: u32) {
    dst[0] = (val & 0xFF) as u8;
    dst[1] = ((val >> 8) & 0xFF) as u8;
    dst[2] = ((val >> 16) & 0xFF) as u8;
}

fn write_riff_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if !payload.len().is_multiple_of(2) {
        out.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_icns_qoi_psd_apng_and_animated_webp() {
        let src = RgbaImage::from_fn(32, 32, |x, y| {
            Rgba([(x * 7) as u8, (y * 7) as u8, 160, if x < 16 { 255 } else { 128 }])
        });

        // 1. QOI 逐像素无损往返
        let qoi = encode_qoi(&src).expect("encode qoi");
        assert_eq!(read_qoi_header(&qoi).expect("qoi hdr").width, 32);
        assert_eq!(decode_qoi(&qoi).expect("decode qoi"), src);

        // 2. ICNS 往返
        let icns = encode_icns(&src).expect("encode icns");
        let icns_img = decode_icns(&icns).expect("decode icns");
        assert_eq!(icns_img.dimensions(), (256, 256));

        // 3. 构造最小 8-bit RGB Raw PSD 并解码验证
        let mut psd = Vec::new();
        psd.extend_from_slice(b"8BPS");
        psd.extend_from_slice(&1u16.to_be_bytes());
        psd.extend_from_slice(&[0u8; 6]);
        psd.extend_from_slice(&3u16.to_be_bytes()); // 3 channels
        psd.extend_from_slice(&2u32.to_be_bytes()); // height = 2
        psd.extend_from_slice(&2u32.to_be_bytes()); // width = 2
        psd.extend_from_slice(&8u16.to_be_bytes()); // 8-bit
        psd.extend_from_slice(&3u16.to_be_bytes()); // RGB
        psd.extend_from_slice(&0u32.to_be_bytes()); // color mode data
        psd.extend_from_slice(&0u32.to_be_bytes()); // resources
        psd.extend_from_slice(&0u32.to_be_bytes()); // layers
        psd.extend_from_slice(&0u16.to_be_bytes()); // compression = 0 raw
        psd.extend_from_slice(&[200, 200, 200, 200]); // R plane
        psd.extend_from_slice(&[100, 100, 100, 100]); // G plane
        psd.extend_from_slice(&[50, 50, 50, 50]); // B plane
        let psd_img = decode_psd(&psd).expect("decode psd");
        assert_eq!(psd_img.get_pixel(0, 0), &Rgba([200, 100, 50, 255]));

        // 4. 多帧 APNG 与 Animated WebP
        let f2 = RgbaImage::from_pixel(32, 32, Rgba([20, 200, 90, 255]));
        let frames = vec![(src, 80), (f2, 120)];
        let apng = encode_apng_frames(&frames).expect("apng");
        assert!(apng.starts_with(&PNG_SIGNATURE));
        let webp_anim = encode_animated_webp_frames(&frames).expect("anim webp");
        assert_eq!(&webp_anim[..4], b"RIFF");
        assert_eq!(&webp_anim[8..12], b"WEBP");
    }
}
