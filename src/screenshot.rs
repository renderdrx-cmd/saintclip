//! Screenshots and thumbnails: one NV12/BGRA frame written once as PNG or
//! JPEG (WIC). Only on request, no permanent background path.

use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows::core::PCWSTR;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat32bppBGRA, IWICBitmapEncoder, IWICBitmapFrameEncode, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// Freier PNG-Dateiname `saintclip_JJJJMMTT_HHMMSS.png` (UTC-Format wie Clips).
pub fn unique_png_path(dir: &Path, now: SystemTime) -> PathBuf {
    let stamp = crate::util::file_timestamp(now);
    let mut candidate = dir.join(format!("saintclip_{stamp}.png"));
    let mut n = 2;
    while candidate.exists() {
        candidate = dir.join(format!("saintclip_{stamp}_{n}.png"));
        n += 1;
    }
    candidate
}

/// NV12 (BT.709, limited range) -> BGRA (4 Bytes/Pixel). Einmalig pro
/// Screenshot, reine Integer-Arithmetik.
pub fn nv12_to_bgra(width: u32, height: u32, nv12: &[u8]) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let y_len = w * h;
    let uv_len = w * (h / 2);
    if nv12.len() < y_len + uv_len {
        return Vec::new();
    }
    let mut out = vec![0u8; w * h * 4];
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    for y in 0..h {
        let uv_row = y_len + (y / 2) * w;
        let row = y * w;
        for x in 0..w {
            let yy = nv12[row + x] as i32;
            let uv_off = uv_row + (x & !1);
            let u = nv12[uv_off] as i32 - 128;
            let v = nv12[uv_off + 1] as i32 - 128;
            let c = (yy - 16).max(0) * 298;
            let r = (c + 459 * v + 128) >> 8;
            let g = (c - 55 * u - 136 * v + 128) >> 8;
            let b = (c + 541 * u + 128) >> 8;
            let o = (row + x) * 4;
            out[o] = clamp(b);
            out[o + 1] = clamp(g);
            out[o + 2] = clamp(r);
            out[o + 3] = 255;
        }
    }
    out
}

/// Loads an image file (PNG/JPEG/...) as BGRA pixels in memory. The file
/// handle is closed before this function returns: the bytes are read once
/// with `fs::read` and decoded from a memory stream, so the file can be
/// deleted at any time while the app runs.
pub fn load_image_bgra(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    decode_image_bgra(&bytes)
}

/// Decodes encoded image bytes (PNG/JPEG/...) into BGRA pixels.
pub fn decode_image_bgra(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    if bytes.is_empty() {
        anyhow::bail!("image file is empty");
    }
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .context("WIC factory could not be created")?;
        let stream = factory.CreateStream().context("WIC stream could not be created")?;
        stream
            .InitializeFromMemory(bytes)
            .context("WIC stream could not use the image memory")?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .context("image decoder could not be created")?;
        let frame = decoder.GetFrame(0).context("image frame missing")?;
        let converter = factory
            .CreateFormatConverter()
            .context("WIC format converter could not be created")?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .context("image format could not be converted")?;
        let (mut w, mut h) = (0u32, 0u32);
        converter.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 || w > 32768 || h > 32768 {
            anyhow::bail!("image has an unsupported size ({w}x{h})");
        }
        let stride = w * 4;
        let mut bgra = vec![0u8; stride as usize * h as usize];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut bgra)
            .context("image pixels could not be read")?;
        Ok((w, h, bgra))
    }
}

/// Writes BGRA pixels as PNG. `bgra` must hold `width * height * 4` bytes.
pub fn save_png(path: &Path, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
    save_wic(path, width, height, bgra, &GUID_ContainerFormatPng)
}

/// Writes BGRA pixels as a small JPEG (gallery thumbnails).
pub fn save_jpeg(path: &Path, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
    save_wic(path, width, height, bgra, &GUID_ContainerFormatJpeg)
}

fn save_wic(
    path: &Path,
    width: u32,
    height: u32,
    bgra: &[u8],
    container: &windows::core::GUID,
) -> Result<()> {
    if width == 0 || height == 0 {
        anyhow::bail!("image is empty");
    }
    let need = width as usize * height as usize * 4;
    if bgra.len() < need {
        anyhow::bail!("image buffer too small ({} < {need})", bgra.len());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok();
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .context("WIC factory could not be created")?;
        let bitmap = factory
            .CreateBitmapFromMemory(
                width,
                height,
                &GUID_WICPixelFormat32bppBGRA,
                width * 4,
                &bgra[..need],
            )
            .context("WIC bitmap could not be created")?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)?;
        let encoder: IWICBitmapEncoder = factory
            .CreateEncoder(container, std::ptr::null())
            .context("image encoder could not be created")?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.context("image frame missing")?;
        frame.Initialize(None)?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(&bitmap, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_black_and_white() {
        // 2x2: Y=16 (black), UV=128 -> black.
        let black = [16u8, 16, 16, 16, 128, 128];
        let bgra = nv12_to_bgra(2, 2, &black);
        assert_eq!(bgra.len(), 16);
        assert!(bgra.chunks(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0 && p[3] == 255));
        // 2x2: Y=235 (white), UV=128 -> white.
        let white = [235u8, 235, 235, 235, 128, 128];
        let bgra = nv12_to_bgra(2, 2, &white);
        assert!(bgra.chunks(4).all(|p| p.iter().take(3).all(|c| *c >= 253)));
        // Buffer too short -> empty.
        assert!(nv12_to_bgra(2, 2, &[0u8; 3]).is_empty());
    }
}
