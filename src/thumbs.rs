//! Thumbnail cache for gallery cards: `%APPDATA%\saintclip\thumbs`.
//!
//! For every saved video clip one small JPEG is written once from a single
//! captured frame (done in the capture thread, no background job). Screenshots
//! use the PNG itself. Nothing is generated while the app is idle.

use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};

/// Logical thumbnail box (16:9). Library cards are smaller than this, so the
/// box is kept small: every visible card bitmap costs w x h x 4 bytes.
pub const THUMB_W: u32 = 256;
pub const THUMB_H: u32 = 144;

/// Folder with cached clip thumbnails.
pub fn thumbs_dir() -> PathBuf {
    crate::config::Config::app_data_dir().join("thumbs")
}

/// Stable 64-bit FNV-1a hash of the full path (case-insensitive), so equal
/// file names in two watched folders never collide.
pub fn path_hash(clip: &Path) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in clip.to_string_lossy().to_lowercase().bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Cached thumbnail path for a clip file (`thumbs\<path hash>.jpg`).
pub fn thumb_path_for(clip: &Path) -> PathBuf {
    thumbs_dir().join(format!("{:016x}.jpg", path_hash(clip)))
}

/// Preview image for a card: screenshots use the picture itself, videos the
/// cached thumbnail (None if it was never generated, e.g. old clips).
pub fn preview_for(clip: &Path, is_photo: bool) -> Option<PathBuf> {
    if is_photo {
        return Some(clip.to_path_buf());
    }
    let p = thumb_path_for(clip);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// Removes the cached thumbnail of a clip (best effort). Also used for
/// screenshots and for files that disappeared from the library.
pub fn remove_thumb(clip: &Path) {
    let p = thumb_path_for(clip);
    if p.is_file() {
        let _ = fs::remove_file(p);
    }
}

/// Thumbnail size for a source frame: fits into 320x180, keeps the aspect
/// ratio and stays even.
pub fn thumb_dims(width: u32, height: u32) -> (u32, u32) {
    if width < 2 || height < 2 {
        return (2, 2);
    }
    let bw = THUMB_W as f64;
    let bh = THUMB_H as f64;
    let scale = (bw / width as f64).min(bh / height as f64);
    let w = ((width as f64 * scale).round() as u32).max(2) & !1;
    let h = ((height as f64 * scale).round() as u32).max(2) & !1;
    (w.min(THUMB_W), h.min(THUMB_H))
}

/// Fits BGRA pixels into a `max_w` x `max_h` box (nearest neighbour). Used
/// for screenshots and older, larger thumbnails so a library card never
/// keeps a full-resolution picture in memory.
pub fn scale_bgra_to_box(
    width: u32,
    height: u32,
    bgra: &[u8],
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || bgra.len() < w.saturating_mul(h).saturating_mul(4) {
        return (0, 0, Vec::new());
    }
    let (tw, th) = thumb_dims(width, height);
    let tw = tw.min(max_w.max(2)).max(1);
    let th = th.min(max_h.max(2)).max(1);
    if tw == width && th == height {
        return (width, height, bgra[..w * h * 4].to_vec());
    }
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    for ty in 0..th as usize {
        let sy = (ty * h / th as usize).min(h - 1);
        for tx in 0..tw as usize {
            let sx = (tx * w / tw as usize).min(w - 1);
            let src = (sy * w + sx) * 4;
            let dst = (ty * tw as usize + tx) * 4;
            out[dst..dst + 4].copy_from_slice(&bgra[src..src + 4]);
        }
    }
    (tw, th, out)
}

/// NV12 -> BGRA with nearest-neighbour downscaling to `tw` x `th`.
/// Pure integer sampling, cheap enough for one frame per saved clip.
pub fn nv12_to_bgra_scaled(
    width: u32,
    height: u32,
    tw: u32,
    th: u32,
    nv12: &[u8],
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let tw = tw.max(1) as usize;
    let th = th.max(1) as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let y_len = w * h;
    let uv_len = w * (h / 2);
    if nv12.len() < y_len + uv_len {
        return Vec::new();
    }
    let mut out = vec![0u8; tw * th * 4];
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    for ty in 0..th {
        let sy = (ty * h / th).min(h - 1);
        let uv_row = y_len + (sy / 2) * w;
        for tx in 0..tw {
            let sx = (tx * w / tw).min(w - 1);
            let yy = nv12[sy * w + sx] as i32;
            let uv_off = uv_row + (sx & !1);
            let u = nv12[uv_off] as i32 - 128;
            let v = nv12[uv_off + 1] as i32 - 128;
            let c = (yy - 16).max(0) * 298;
            let r = (c + 459 * v + 128) >> 8;
            let g = (c - 55 * u - 136 * v + 128) >> 8;
            let b = (c + 541 * u + 128) >> 8;
            let o = (ty * tw + tx) * 4;
            out[o] = clamp(b);
            out[o + 1] = clamp(g);
            out[o + 2] = clamp(r);
            out[o + 3] = 255;
        }
    }
    out
}

/// Creates the cached JPEG thumbnail for an imported video with the Windows
/// shell thumbnail provider. One file at a time; returns Ok(false) when no
/// thumbnail is available.
#[cfg(windows)]
pub fn save_shell_thumb(clip: &Path) -> Result<bool> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::DeleteObject;
    use windows::Win32::Graphics::Imaging::{
        IWICImagingFactory, WICBitmapLockRead, WICBitmapUseAlpha, CLSID_WICImagingFactory,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
        SIIGBF_THUMBNAILONLY, SIIGBF,
    };

    let dest = thumb_path_for(clip);
    if dest.is_file() {
        return Ok(true);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).ok();
    }
    let wide: Vec<u16> = clip
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let factory = SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(
            PCWSTR(wide.as_ptr()),
            None,
        )?;
        let hbm = factory.GetImage(
            SIZE {
                cx: THUMB_W as i32,
                cy: THUMB_H as i32,
            },
            SIIGBF(SIIGBF_THUMBNAILONLY.0 | SIIGBF_BIGGERSIZEOK.0),
        )?;
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bitmap = wic.CreateBitmapFromHBITMAP(hbm, None, WICBitmapUseAlpha);
        let _ = DeleteObject(hbm);
        let bitmap = bitmap?;
        let (mut w, mut h) = (0u32, 0u32);
        bitmap.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 {
            return Ok(false);
        }
        let lock = bitmap.Lock(std::ptr::null(), WICBitmapLockRead.0 as u32)?;
        let stride = lock.GetStride()? as usize;
        let mut size = 0u32;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        lock.GetDataPointer(&mut size, &mut ptr)?;
        if ptr.is_null() || (size as usize) < stride.saturating_mul(h as usize) {
            return Ok(false);
        }
        let row_bytes = w as usize * 4;
        let mut bgra = vec![0u8; row_bytes * h as usize];
        for y in 0..h as usize {
            let row = std::slice::from_raw_parts(ptr.add(y * stride), row_bytes);
            bgra[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(row);
        }
        drop(lock);
        let ok = crate::screenshot::save_jpeg(&dest, w, h, &bgra).is_ok();
        Ok(ok)
    }
}

#[cfg(not(windows))]
pub fn save_shell_thumb(_clip: &Path) -> Result<bool> {
    Ok(false)
}

/// Writes one small JPEG thumbnail from an NV12 frame. Called once when a clip
/// is created.
pub fn save_nv12_thumb(path: &Path, width: u32, height: u32, nv12: &[u8]) -> Result<()> {
    let (tw, th) = thumb_dims(width, height);
    let bgra = nv12_to_bgra_scaled(width, height, tw, th, nv12);
    if bgra.is_empty() {
        anyhow::bail!("frame buffer too small for a thumbnail");
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok();
    }
    crate::screenshot::save_jpeg(path, tw, th, &bgra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_size_fits_box() {
        assert_eq!(thumb_dims(1920, 1080), (256, 144));
        assert_eq!(thumb_dims(1280, 720), (256, 144));
        let (w, h) = thumb_dims(1080, 1920);
        assert!(w <= THUMB_W && h <= THUMB_H);
        assert_eq!((w % 2, h % 2), (0, 0));
        let (w, h) = thumb_dims(1440, 1080);
        assert_eq!((w, h), (192, 144));
        let (w, h) = thumb_dims(720, 1280);
        assert!(w <= THUMB_W && h <= THUMB_H);
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
    }

    #[test]
    fn full_resolution_picture_is_scaled_down_for_a_card() {
        // 640x360 BGRA picture scaled into the 256x144 thumbnail box.
        let w = 640u32;
        let h = 360u32;
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for (i, px) in bgra.chunks_exact_mut(4).enumerate() {
            px[0] = (i % 251) as u8;
            px[1] = (i % 241) as u8;
            px[2] = (i % 239) as u8;
            px[3] = 255;
        }
        let (tw, th, out) = scale_bgra_to_box(w, h, &bgra, THUMB_W, THUMB_H);
        assert_eq!((tw, th), (256, 144));
        assert_eq!(out.len(), (tw * th * 4) as usize);
        assert!(out.len() < bgra.len() / 4);
        // Pixel (0,0) comes from the source corner; other pixels use
        // nearest-neighbour floor sampling.
        assert_eq!(&out[0..3], &bgra[0..3]);
        let last = out.len() - 4;
        let (sx, sy) = (
            ((tw as usize - 1) * w as usize / tw as usize).min(w as usize - 1),
            ((th as usize - 1) * h as usize / th as usize).min(h as usize - 1),
        );
        let src_last = (sy * w as usize + sx) * 4;
        assert_eq!(&out[last..last + 3], &bgra[src_last..src_last + 3]);
        // Invalid input gives an empty result.
        assert_eq!(scale_bgra_to_box(4, 4, &[0u8; 10], 8, 8).0, 0);
    }

    #[test]
    fn scaled_nv12_has_expected_size_and_color() {
        // 4x2 black frame (Y=16, UV=128) -> 2x2 BGRA black.
        let mut nv12 = vec![16u8; 4 * 2];
        nv12.extend_from_slice(&[128u8; 4 * 2 / 2]);
        let bgra = nv12_to_bgra_scaled(4, 2, 2, 2, &nv12);
        assert_eq!(bgra.len(), 16);
        assert!(bgra.chunks(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0 && p[3] == 255));
        assert!(nv12_to_bgra_scaled(4, 2, 2, 2, &[0u8; 3]).is_empty());
    }

    #[test]
    fn thumb_path_is_in_cache_dir() {
        let a = thumb_path_for(Path::new("C:\\Videos\\saintclip_20261219_120000.mp4"));
        let b = thumb_path_for(Path::new("D:\\Clips\\saintclip_20261219_120000.mp4"));
        assert_ne!(a, b);
        assert!(a.to_string_lossy().contains("thumbs"));
        assert_eq!(thumb_path_for(Path::new("C:\\Videos\\saintclip_20261219_120000.mp4")), a);
        assert_eq!(
            preview_for(Path::new("C:\\Videos\\shot.png"), true),
            Some(PathBuf::from("C:\\Videos\\shot.png"))
        );
    }
}
