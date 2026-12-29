//! 一级项「zpack ▸」的图标：透明底双色 Z，造型缩到 85% 居中（与 macOS `gen-menu-icon.py` 同一比例）。
//!
//! 源图 `assets/zpack-icon-1024.png` 以 `include_bytes!` 编进 DLL（仓库不另加二进制）；运行时经 WIC 解码、
//! 用 WIC 的缩放器按当前 DPI 取尺寸，再把造型缩到 85% 贴回透明画布，最后预乘后交给菜单（`MIIM_BITMAP`）。
//! WIC 失败就没有图标，菜单照出。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

use windows::core::Result;
use windows::Win32::Foundation::{E_FAIL, HGLOBAL, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, DeleteObject, GetDC, HBITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HDC, ReleaseDC,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IStream, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STREAM_SEEK_SET,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};

/// 造型相对原大的比例（2026-11-23 用户两轮定案：原大偏大、90% 仍偏大、定为 85%）
pub const GLYPH_SCALE: f32 = 0.85;

/// 菜单图标在 100% DPI 下的边长（像素），与系统菜单图标同档
pub const BASE_ICON_SIZE: u32 = 16;

/// 源图：与 macOS 菜单图标同一张透明底双色 Z
const ICON_PNG: &[u8] = include_bytes!("../../../../../assets/zpack-icon-1024.png");

/// 位图缓存按尺寸存（句柄以数值形式存：`HBITMAP` 不是 `Send`）；菜单每次右键都重建，不能每次解码 1024² 的 PNG
static ICON_CACHE: OnceLock<Mutex<HashMap<u32, usize>>> = OnceLock::new();

/// 一张已解码的图像（行序自上而下，非预乘）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// 每像素 4 字节，字节序 B G R A（WIC `32bppRGBA` 在小端内存里的样子，正好也是 32 位 DIB 要的通道序）
    pub pixels: Vec<u8>,
}

/// 把造型贴到画布正中，四周透明（纯函数；缩放由调用方用 WIC 做好）
pub fn inset_glyph(canvas: &RgbaImage, glyph: &RgbaImage) -> RgbaImage {
    let offset_x = canvas.width.saturating_sub(glyph.width) / 2;
    let offset_y = canvas.height.saturating_sub(glyph.height) / 2;
    let mut pixels = vec![0u8; (canvas.width * canvas.height * 4) as usize];
    for row in 0..glyph.height {
        for column in 0..glyph.width {
            let from = ((row * glyph.width + column) * 4) as usize;
            let to = (((offset_y + row) * canvas.width + offset_x + column) * 4) as usize;
            pixels[to..to + 4].copy_from_slice(&glyph.pixels[from..from + 4]);
        }
    }
    RgbaImage { width: canvas.width, height: canvas.height, pixels }
}

/// 非预乘 → 预乘（菜单位图要的是预乘；通道序、行序都不变）
pub fn premultiply(image: &RgbaImage) -> Vec<u8> {
    let mut out = vec![0u8; image.pixels.len()];
    for (target, source) in out.as_chunks_mut::<4>().0.iter_mut().zip(image.pixels.as_chunks::<4>().0) {
        let alpha = source[3] as u32;
        for channel in 0..3 {
            target[channel] = ((source[channel] as u32 * alpha + 127) / 255) as u8;
        }
        target[3] = source[3];
    }
    out
}

/// 造 85% 居中的造型尺寸（纯函数：给定画布边长，返回造型边长）
pub fn glyph_size(canvas_size: u32) -> u32 {
    ((canvas_size as f32 * GLYPH_SCALE).round() as u32).max(1)
}

/// 取当前 DPI 下的菜单位图；失败返回 `None`（菜单照出，只是没图标）
pub fn menu_icon(window: HWND) -> Option<HBITMAP> {
    let dpi = unsafe {
        let dpi = if window.is_invalid() { 0 } else { GetDpiForWindow(window) };
        if dpi == 0 { GetDpiForSystem() } else { dpi }
    };
    let size = (BASE_ICON_SIZE * dpi / 96).max(BASE_ICON_SIZE);
    menu_icon_for_size(size)
}

/// 指定边长的位图（缓存）
pub fn menu_icon_for_size(size: u32) -> Option<HBITMAP> {
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().ok()?;
    if let Some(handle) = guard.get(&size) {
        return Some(HBITMAP(*handle as *mut c_void));
    }
    let bitmap = build_bitmap(size).ok()?;
    guard.insert(size, bitmap.0 as usize);
    Some(bitmap)
}

/// 解码 → 缩到 85% 居中 → 预乘 → 32 位 DIB
fn build_bitmap(size: u32) -> Result<HBITMAP> {
    let glyph = decode_scaled(glyph_size(size))?;
    let canvas = RgbaImage { width: size, height: size, pixels: Vec::new() };
    let pixels = premultiply(&inset_glyph(&canvas, &glyph));
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size as i32,
        // 负高度 = 自上而下的行序，与 WIC CopyPixels 一致
        biHeight: -(size as i32),
        biPlanes: 1,
        biBitCount: 32,
        ..Default::default()
    };
    let info = BITMAPINFO { bmiHeader: header, bmiColors: Default::default() };
    let mut bits: *mut c_void = null_mut();
    // SAFETY: info 与 bits 都指向本函数的有效内存；DIB 不借用任何外部资源
    let bitmap = unsafe {
        let screen: HDC = GetDC(None);
        let created = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let _ = ReleaseDC(None, screen);
        created
    }?;
    if bits.is_null() {
        // SAFETY: bitmap 由 CreateDIBSection 刚建立
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
        return Err(windows::core::Error::new(E_FAIL, "CreateDIBSection 没给出像素指针"));
    }
    // SAFETY: DIB 刚建立，大小 size×size×4，与 pixels 等长
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
    }
    Ok(bitmap)
}

/// WIC 解码内嵌 PNG 并缩到 `side × side`（Fant 插值：系统给小图标的默认档）
fn decode_scaled(side: u32) -> Result<RgbaImage> {
    // SAFETY: 全是按 COM 约定调系统组件，参数都是有效值
    unsafe {
        // 资源管理器早已初始化过 COM（这时返回 S_FALSE）；测试进程里没有，这里补一次。
        // 线程若已按别的模式（MTA）初始化过，会返回 RPC_E_CHANGED_MODE——那也算就绪（WIC 两种单元模式都能用），
        // 不放行的话 MTA 线程上会白白丢掉图标。
        // 不配对 CoUninitialize：解掉宿主进程自己的那一次初始化不是我们该做的事。
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if initialized.is_err() && initialized != RPC_E_CHANGED_MODE {
            return Err(initialized.into());
        }
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream: IStream = CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true)?;
        let written = stream.Write(ICON_PNG.as_ptr().cast(), ICON_PNG.len() as u32, None);
        written.ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)?;
        let frame = decoder.GetFrame(0)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(&frame, &GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&converter, side, side, WICBitmapInterpolationModeFant)?;
        let mut pixels = vec![0u8; (side * side * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), side * 4, &mut pixels)?;
        Ok(RgbaImage { width: side, height: side, pixels })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::GetDIBits;

    fn solid(width: u32, height: u32, bgra: [u8; 4]) -> RgbaImage {
        RgbaImage { width, height, pixels: bgra.repeat((width * height) as usize) }
    }

    #[test]
    fn glyph_is_scaled_to_85_percent_of_the_canvas() {
        assert_eq!(glyph_size(16), 14);
        assert_eq!(glyph_size(20), 17);
        assert_eq!(glyph_size(32), 27);
        assert_eq!(glyph_size(1), 1);
    }

    #[test]
    fn glyph_is_centered_on_a_transparent_canvas() {
        let canvas = solid(4, 4, [0, 0, 0, 0]);
        let glyph = solid(2, 2, [10, 20, 30, 255]);
        let inset = inset_glyph(&canvas, &glyph);
        assert_eq!((inset.width, inset.height), (4, 4));
        assert_eq!(&inset.pixels[20..24], &[10, 20, 30, 255], "(1,1)");
        assert_eq!(&inset.pixels[40..44], &[10, 20, 30, 255], "(2,2)");
        assert_eq!(&inset.pixels[0..4], &[0, 0, 0, 0]);
        assert_eq!(&inset.pixels[15 * 4..16 * 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn premultiplication_scales_by_alpha_and_keeps_channel_order() {
        let image = solid(1, 1, [50, 100, 200, 128]);
        let expected: Vec<u8> = [50u32, 100, 200].iter().map(|value| ((value * 128 + 127) / 255) as u8).collect();
        assert_eq!(premultiply(&image), vec![expected[0], expected[1], expected[2], 128]);
        assert_eq!(premultiply(&solid(1, 1, [3, 2, 1, 255])), vec![3, 2, 1, 255]);
        assert_eq!(premultiply(&solid(1, 1, [9, 9, 9, 0])), vec![0, 0, 0, 0]);
    }

    /// 读回 32 位 DIB 的像素（BGRA 预乘，自上而下）
    fn read_pixels(bitmap: HBITMAP, side: u32) -> Vec<u8> {
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side as i32,
            biHeight: -(side as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut info = BITMAPINFO { bmiHeader: header, bmiColors: Default::default() };
        let mut pixels = vec![0u8; (side * side * 4) as usize];
        // SAFETY: bitmap 是有效的 DIB 段位图；pixels 与 info 指向本函数的有效内存
        let lines = unsafe {
            let screen: HDC = GetDC(None);
            let lines = GetDIBits(screen, bitmap, 0, side, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
            let _ = ReleaseDC(None, screen);
            lines
        };
        assert_eq!(lines, side as i32, "GetDIBits 应读满");
        pixels
    }

    #[test]
    fn the_embedded_png_decodes_into_a_bitmap_with_the_two_tone_z() {
        let bitmap = menu_icon_for_size(16).expect("内嵌 PNG 应能经 WIC 解码成位图");
        let again = menu_icon_for_size(16).expect("第二次应命中缓存");
        assert_eq!(bitmap.0, again.0, "同尺寸应返回同一个句柄");
        let pixels = read_pixels(bitmap, 16);
        assert_eq!(&pixels[0..4], &[0, 0, 0, 0], "左上角应透明（85% 居中留边）");
        let center = &pixels[(8 * 16 + 8) * 4..(8 * 16 + 8) * 4 + 4];
        assert!(center[3] > 0, "中心应不透明：{center:?}");
        // 品牌双色（字节序 B G R A）：蓝 #376DB5 = B181 G109 R55；青绿 #72C3A0 = B160 G195 R114
        let opaque: Vec<&[u8; 4]> = pixels.as_chunks::<4>().0.iter().filter(|px| px[3] > 200).collect();
        assert!(opaque.len() > 40, "不透明像素应有相当数量：{}", opaque.len());
        let blue = opaque.iter().filter(|px| px[0] as u32 > px[2] as u32 + 60).count();
        let green = opaque.iter().filter(|px| px[1] as u32 > px[2] as u32 + 40 && px[1] >= px[0] + 20).count();
        assert!(blue > 10, "应有品牌蓝像素：{blue}");
        assert!(green > 5, "应有品牌青绿像素：{green}");
    }
}
