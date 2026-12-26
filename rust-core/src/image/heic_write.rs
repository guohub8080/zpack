//! 零新增依赖写出 `.heic` 静态图片（借鉴 Filee `HeicWriter` 思路）：
//!
//! 1. 通过内存管道调用内置 / 外置 FFmpeg 的 `libx265`（或系统可用 HEVC 编码器），将 RGBA8 像素（奇数尺寸自动补偶，
//!    并写入 ISO-BMFF `clap` 净孔径无损裁回原精确尺寸）编码为单帧 Intra H.265 Annex-B 裸码流；
//! 2. 纯 Rust 解析 Annex-B 起始码，提取 `VPS (32)`、`SPS (33)`、`PPS (34)` 与 `IDR` 切片 NAL 单元，
//!    从 `VPS/SPS` RBSP 中解析精确的 12 字节 `profile_tier_level` 参数构造 `hvcC`；
//! 3. 纯 Rust 封装符合 ISO/IEC 23008-12 (HEIF / MIAF) 规范的 `ftyp(heic)` + `meta` + `mdat` 容器。

use std::time::Duration;

use image::{Rgba, RgbaImage};

use crate::archive::EngineError;
use crate::media::ffmpegcli::Tool;
use crate::media::toolprocess::tool_error;

/// 单张 HEIC 编码超时上限
const HEIC_ENCODE_TIMEOUT: Duration = Duration::from_secs(120);

/// 将 RGBA8 图像编码为标准 `.heic` 容器字节流
pub(crate) fn encode_heic(pixels: &RgbaImage, quality: u8) -> Result<Vec<u8>, EngineError> {
    if !super::libav::ffmpeg_available() {
        return Err(EngineError::Message(
            "编码 HEIC 需要内置或外置 FFmpeg（libx265）".to_string(),
        ));
    }
    let (orig_w, orig_h) = pixels.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return Err(EngineError::Message("编码 heic 失败: 图片尺寸为空".to_string()));
    }

    // YUV420 要求编码宽高为偶数；若原图为奇数边，边缘复写 1px 并在容器头通过 clap 盒子精确裁回原宽高
    let enc_w = orig_w + (orig_w % 2);
    let enc_h = orig_h + (orig_h % 2);
    let padded = pad_to_even_over_white(pixels, enc_w, enc_h);

    let annex_b = encode_hevc_intra_annex_b(&padded, quality)?;
    mux_heic_container(&annex_b, orig_w, orig_h, enc_w, enc_h)
}

fn pad_to_even_over_white(src: &RgbaImage, enc_w: u32, enc_h: u32) -> RgbaImage {
    let (orig_w, orig_h) = src.dimensions();
    RgbaImage::from_fn(enc_w, enc_h, |x, y| {
        let sx = x.min(orig_w - 1);
        let sy = y.min(orig_h - 1);
        let [r, g, b, a] = src.get_pixel(sx, sy).0;
        if a == 255 {
            Rgba([r, g, b, 255])
        } else {
            let a16 = u16::from(a);
            let inv = 255u16 - a16;
            Rgba([
                ((u16::from(r) * a16 + 255 * inv + 127) / 255) as u8,
                ((u16::from(g) * a16 + 255 * inv + 127) / 255) as u8,
                ((u16::from(b) * a16 + 255 * inv + 127) / 255) as u8,
                255,
            ])
        }
    })
}

fn encode_hevc_intra_annex_b(even_img: &RgbaImage, quality: u8) -> Result<Vec<u8>, EngineError> {
    let runner = super::tool_runner()?;
    let (w, h) = even_img.dimensions();
    // quality 1..100 映射至 x265 CRF 46..10（默认 q=92 -> crf=14，高画质且体积显著小于 JPG）
    let crf = (50 - ((u16::from(quality.clamp(1, 100)) * 40) / 100)).clamp(10, 48);

    let args: Vec<String> = [
        "-v",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s:v",
        &format!("{w}x{h}"),
        "-i",
        "pipe:0",
        "-frames:v",
        "1",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx265",
        "-preset",
        "medium",
        "-crf",
        &crf.to_string(),
        "-x265-params",
        "keyint=1:bframes=0:info=0:repeat-headers=1:log-level=error",
        "-f",
        "hevc",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    let run = runner
        .run_with_stdin(Tool::Ffmpeg, &args, even_img.as_raw(), Some(HEIC_ENCODE_TIMEOUT))
        .map_err(tool_error)?;
    if run.exit_code != 0 || run.stdout.is_empty() {
        let detail = run
            .stderr_text()
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or("libx265 编码器不可用")
            .to_string();
        return Err(EngineError::Message(format!("编码 HEIC 裸流失败: {detail}")));
    }
    Ok(run.stdout)
}

pub(crate) fn mux_heic_container(
    annex_b: &[u8],
    orig_w: u32,
    orig_h: u32,
    enc_w: u32,
    enc_h: u32,
) -> Result<Vec<u8>, EngineError> {
    let nals = split_annex_b_nals(annex_b);
    let mut vps_list: Vec<&[u8]> = Vec::new();
    let mut sps_list: Vec<&[u8]> = Vec::new();
    let mut pps_list: Vec<&[u8]> = Vec::new();
    let mut slice_nals: Vec<&[u8]> = Vec::new();

    for nal in nals {
        if nal.len() < 2 {
            continue;
        }
        let nal_type = (nal[0] >> 1) & 0x3F;
        match nal_type {
            32 => vps_list.push(nal),
            33 => sps_list.push(nal),
            34 => pps_list.push(nal),
            // AUD (35), EOS (36), EOB (37), FD (38) 不放入静态图像 sample
            35..=38 => {}
            // SEI (39, 40) 与 VCL 图像帧切片 (0..=31) 写入 mdat sample
            _ => slice_nals.push(nal),
        }
    }

    if sps_list.is_empty() || pps_list.is_empty() || slice_nals.is_empty() {
        return Err(EngineError::Message(
            "HEVC 编码流缺少必要的 SPS / PPS / 图像切片单元".to_string(),
        ));
    }

    let hvcc_box = build_hvcc_box(&vps_list, &sps_list, &pps_list);
    let ispe_box = build_ispe_box(enc_w, enc_h);
    let need_clap = orig_w != enc_w || orig_h != enc_h;
    let clap_box = need_clap.then(|| build_clap_box(orig_w, orig_h, enc_w, enc_h));
    let pixi_box = build_pixi_box();

    // ipco：属性索引从 1 开始：1 = hvcC (essential), 2 = ispe, [3 = clap (essential)], last = pixi
    let mut ipco_children = Vec::new();
    ipco_children.extend_from_slice(&hvcc_box);
    ipco_children.extend_from_slice(&ispe_box);
    if let Some(ref clap) = clap_box {
        ipco_children.extend_from_slice(clap);
    }
    ipco_children.extend_from_slice(&pixi_box);
    let ipco_box = make_box(b"ipco", &ipco_children);

    let mut assocs: Vec<(u8, bool)> = vec![(1, true), (2, false)];
    if need_clap {
        assocs.push((3, true));
        assocs.push((4, false));
    } else {
        assocs.push((3, false));
    }
    let ipma_box = build_ipma_box(1, &assocs);
    let iprp_box = make_box(b"iprp", &[ipco_box, ipma_box].concat());

    let hdlr_box = build_pict_hdlr_box();
    let pitm_box = build_pitm_box(1);
    let iinf_box = build_iinf_hvc1_box(1);

    // 构造 4 字节大端长度前缀的 HVCC mdat 载荷
    let mut sample_payload = Vec::new();
    for nal in &slice_nals {
        sample_payload.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        sample_payload.extend_from_slice(nal);
    }
    let sample_len = sample_payload.len() as u32;

    let ftyp_box = build_ftyp_heic_box();

    // 先以占位 offset=0 构建一次 meta 算出精确的 mdat 数据起始偏移，再回填真实绝对偏移
    let build_meta_with_offset = |mdat_payload_offset: u32| -> Vec<u8> {
        let iloc = build_iloc_box(1, mdat_payload_offset, sample_len);
        let mut meta_body = Vec::new();
        meta_body.extend_from_slice(&0u32.to_be_bytes()); // FullBox version=0, flags=0
        meta_body.extend_from_slice(&hdlr_box);
        meta_body.extend_from_slice(&pitm_box);
        meta_body.extend_from_slice(&iloc);
        meta_body.extend_from_slice(&iinf_box);
        meta_body.extend_from_slice(&iprp_box);
        make_box(b"meta", &meta_body)
    };

    let dummy_meta = build_meta_with_offset(0);
    let mdat_payload_offset = (ftyp_box.len() + dummy_meta.len() + 8) as u32;
    let final_meta = build_meta_with_offset(mdat_payload_offset);
    let mdat_box = make_box(b"mdat", &sample_payload);

    let mut out = Vec::with_capacity(ftyp_box.len() + final_meta.len() + mdat_box.len());
    out.extend_from_slice(&ftyp_box);
    out.extend_from_slice(&final_meta);
    out.extend_from_slice(&mdat_box);
    Ok(out)
}

fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut idx = 0usize;
    while idx + 3 <= data.len() {
        if idx + 4 <= data.len() && data[idx..idx + 4] == [0, 0, 0, 1] {
            starts.push((idx, idx + 4));
            idx += 4;
        } else if data[idx..idx + 3] == [0, 0, 1] {
            starts.push((idx, idx + 3));
            idx += 3;
        } else {
            idx += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (pos, &(_, payload_start)) in starts.iter().enumerate() {
        let payload_end = starts.get(pos + 1).map_or(data.len(), |&(next_sc, _)| next_sc);
        if payload_end > payload_start {
            nals.push(&data[payload_start..payload_end]);
        }
    }
    nals
}

fn unescape_rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut idx = 0usize;
    while idx < nal.len() {
        if idx + 2 < nal.len() && nal[idx] == 0 && nal[idx + 1] == 0 && nal[idx + 2] == 3 {
            out.push(0);
            out.push(0);
            idx += 3;
        } else {
            out.push(nal[idx]);
            idx += 1;
        }
    }
    out
}

fn build_hvcc_box(vps_list: &[&[u8]], sps_list: &[&[u8]], pps_list: &[&[u8]]) -> Vec<u8> {
    // 从 VPS RBSP 偏移 6..18 提取标准 12 字节 general_profile_tier_level；若无 VPS 则给 Main Profile 缺省值
    let mut ptl = [0u8; 12];
    ptl[0] = 0x01; // Main profile (profile_idc = 1)
    ptl[1] = 0x60; // profile_compatibility_flags
    ptl[5] = 0xB0; // progressive + non-interlaced constraint flags
    ptl[11] = 120; // level 4.0 (120 = 4.0 * 30)

    if let Some(first_vps) = vps_list.first() {
        let rbsp = unescape_rbsp(first_vps);
        // 2B NAL header + 4B VPS header (vps_id/base/max_layers/sub_layers/temporal_id_nesting + 0xFFFF) = offset 6
        if rbsp.len() >= 18 {
            ptl.copy_from_slice(&rbsp[6..18]);
        }
    }

    let mut arrays: Vec<(u8, &[&[u8]])> = Vec::new();
    if !vps_list.is_empty() {
        arrays.push((32, vps_list));
    }
    arrays.push((33, sps_list));
    arrays.push((34, pps_list));

    let mut rec = Vec::new();
    rec.push(1); // configurationVersion = 1
    rec.extend_from_slice(&ptl); // 12 bytes profile_tier_level
    rec.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved 1111 + min_spatial_segmentation_idc = 0
    rec.push(0xFC); // reserved 111111 + parallelismType = 0
    rec.push(0xFC | 1); // reserved 111111 + chromaFormat = 1 (4:2:0)
    rec.push(0xF8); // reserved 11111 + bitDepthLumaMinus8 = 0
    rec.push(0xF8); // reserved 11111 + bitDepthChromaMinus8 = 0
    rec.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate = 0
    rec.push(0x03); // constantFrameRate=0, numTemporalLayers=0, temporalIdNested=0, lengthSizeMinusOne=3 (4B)
    rec.push(arrays.len() as u8);

    for (nal_type, list) in arrays {
        rec.push(0x80 | (nal_type & 0x3F)); // array_completeness = 1
        rec.extend_from_slice(&(list.len() as u16).to_be_bytes());
        for nal in list {
            rec.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            rec.extend_from_slice(nal);
        }
    }
    make_box(b"hvcC", &rec)
}

fn build_ftyp_heic_box() -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(b"heic"); // major_brand
    payload.extend_from_slice(&0u32.to_be_bytes()); // minor_version
    payload.extend_from_slice(b"mif1");
    payload.extend_from_slice(b"miaf");
    payload.extend_from_slice(b"heic");
    payload.extend_from_slice(b"hevc");
    make_box(b"ftyp", &payload)
}

fn build_pict_hdlr_box() -> Vec<u8> {
    let mut payload = Vec::with_capacity(25);
    payload.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    payload.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    payload.extend_from_slice(b"pict"); // handler_type
    payload.extend_from_slice(&[0u8; 12]); // reserved
    payload.push(0); // empty UTF-8 name null terminator
    make_box(b"hdlr", &payload)
}

fn build_pitm_box(item_id: u16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0
    payload.extend_from_slice(&item_id.to_be_bytes());
    make_box(b"pitm", &payload)
}

fn build_iinf_hvc1_box(item_id: u16) -> Vec<u8> {
    let mut infe = Vec::new();
    infe.push(2); // version = 2
    infe.extend_from_slice(&[0, 0, 0]); // flags = 0
    infe.extend_from_slice(&item_id.to_be_bytes());
    infe.extend_from_slice(&0u16.to_be_bytes()); // item_protection_index = 0
    infe.extend_from_slice(b"hvc1"); // item_type
    infe.push(0); // item_name = ""
    let infe_box = make_box(b"infe", &infe);

    let mut iinf = Vec::with_capacity(6 + infe_box.len());
    iinf.extend_from_slice(&0u32.to_be_bytes()); // version = 0, flags = 0
    iinf.extend_from_slice(&1u16.to_be_bytes()); // entry_count = 1
    iinf.extend_from_slice(&infe_box);
    make_box(b"iinf", &iinf)
}

fn build_iloc_box(item_id: u16, offset: u32, length: u32) -> Vec<u8> {
    let mut iloc = Vec::with_capacity(22);
    iloc.extend_from_slice(&0u32.to_be_bytes()); // version = 0, flags = 0
    iloc.push(0x44); // offset_size = 4, length_size = 4
    iloc.push(0x00); // base_offset_size = 0, reserved = 0
    iloc.extend_from_slice(&1u16.to_be_bytes()); // item_count = 1
    iloc.extend_from_slice(&item_id.to_be_bytes());
    iloc.extend_from_slice(&0u16.to_be_bytes()); // data_reference_index = 0 (same file)
    iloc.extend_from_slice(&1u16.to_be_bytes()); // extent_count = 1
    iloc.extend_from_slice(&offset.to_be_bytes());
    iloc.extend_from_slice(&length.to_be_bytes());
    make_box(b"iloc", &iloc)
}

fn build_ispe_box(width: u32, height: u32) -> Vec<u8> {
    let mut ispe = Vec::with_capacity(12);
    ispe.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0
    ispe.extend_from_slice(&width.to_be_bytes());
    ispe.extend_from_slice(&height.to_be_bytes());
    make_box(b"ispe", &ispe)
}

fn build_clap_box(orig_w: u32, orig_h: u32, enc_w: u32, enc_h: u32) -> Vec<u8> {
    // 中心偏移：horizOff = (orig_w - enc_w)/2，分数形式写为 (orig_w as i32 - enc_w as i32) / 2
    let h_off_n = (orig_w as i32) - (enc_w as i32);
    let v_off_n = (orig_h as i32) - (enc_h as i32);
    let mut clap = Vec::with_capacity(32);
    clap.extend_from_slice(&orig_w.to_be_bytes());
    clap.extend_from_slice(&1u32.to_be_bytes());
    clap.extend_from_slice(&orig_h.to_be_bytes());
    clap.extend_from_slice(&1u32.to_be_bytes());
    clap.extend_from_slice(&h_off_n.to_be_bytes());
    clap.extend_from_slice(&2u32.to_be_bytes());
    clap.extend_from_slice(&v_off_n.to_be_bytes());
    clap.extend_from_slice(&2u32.to_be_bytes());
    make_box(b"clap", &clap)
}

fn build_pixi_box() -> Vec<u8> {
    let mut pixi = Vec::with_capacity(8);
    pixi.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0
    pixi.push(3); // 3 channels (YCbCr -> RGB 8-bit)
    pixi.extend_from_slice(&[8, 8, 8]);
    make_box(b"pixi", &pixi)
}

fn build_ipma_box(item_id: u16, assocs: &[(u8, bool)]) -> Vec<u8> {
    let mut ipma = Vec::with_capacity(11 + assocs.len());
    ipma.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0 (7-bit index)
    ipma.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
    ipma.extend_from_slice(&item_id.to_be_bytes());
    ipma.push(assocs.len() as u8);
    for &(idx, essential) in assocs {
        let byte = (if essential { 0x80 } else { 0x00 }) | (idx & 0x7F);
        ipma.push(byte);
    }
    make_box(b"ipma", &ipma)
}

fn make_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::heifmeta;

    #[test]
    fn muxes_valid_heif_container_parsed_by_heifmeta() {
        // 构造带 VPS(32)、SPS(33)、PPS(34) 与 IDR_W_RADL(19) 的模拟 Annex-B 流并验证 heifmeta 能读回主图尺寸
        let mut fake_annex_b = Vec::new();
        fake_annex_b.extend_from_slice(&[0, 0, 0, 1, 32 << 1, 1]);
        fake_annex_b.extend_from_slice(&[0u8; 18]);
        fake_annex_b.extend_from_slice(&[0, 0, 0, 1, 33 << 1, 1, 0x01, 0x02, 0x03]);
        fake_annex_b.extend_from_slice(&[0, 0, 0, 1, 34 << 1, 1, 0x04, 0x05]);
        fake_annex_b.extend_from_slice(&[0, 0, 0, 1, 19 << 1, 1, 0xAA, 0xBB, 0xCC]);

        let heic = mux_heic_container(&fake_annex_b, 640, 480, 640, 480).expect("mux heic");
        assert_eq!(&heic[4..12], b"ftypheic");
        let primary = heifmeta::primary_item(&heic).expect("heifmeta recognizes primary item");
        assert_eq!(primary.extent, Some((640, 480)));
    }
}
