//! NV12-Ruecklesung (Staging -> Media-Foundation-Puffer) + Schwarz-Erkennung.

use super::prelude::*;

/// Kopiert die fertige NV12-Textur in die Staging-Textur, liest sie einmal in
/// den Systemspeicher und prueft billig, ob das Bild schwarz ist.
pub(super) unsafe fn read_back(
    context: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    nv12_texture: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<(IMFSample, IMFMediaBuffer, bool)> {
    // NV12-Textur in die wiederverwendete Staging-Textur kopieren und
    // einmal in den RAM lesen (kein zusaetzliches Kopieren pro Frame).
    context.CopyResource(staging, nv12_texture);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    context
        .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        .context("NV12 staging texture could not be read")?;
    let w = width as usize;
    let h = height as usize;
    let len = w * h * 3 / 2;
    let row_pitch = mapped.RowPitch as usize;
    // Ziel ist direkt der Media-Foundation-Puffer im Systemspeicher:
    // ein einziger Copy aus dem gemappten Staging-Bereich, danach Unmap.
    let buffer = MFCreateMemoryBuffer(len as u32)?;
    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    let mut dst_len: u32 = 0;
    buffer.Lock(&mut dst_ptr, Some(&mut dst_len), None)?;
    if !mapped.pData.is_null() && !dst_ptr.is_null() {
        let base = mapped.pData as *const u8;
        if row_pitch == w {
            std::ptr::copy_nonoverlapping(base, dst_ptr, w * h);
            std::ptr::copy_nonoverlapping(
                base.add(row_pitch * h),
                dst_ptr.add(w * h),
                w * h / 2,
            );
        } else {
            for row in 0..h {
                let src = base.add(row * row_pitch);
                std::ptr::copy_nonoverlapping(src, dst_ptr.add(row * w), w);
            }
            let uv_base = base.add(row_pitch * h);
            let uv_dst = dst_ptr.add(w * h);
            for row in 0..(h / 2) {
                let src = uv_base.add(row * row_pitch);
                std::ptr::copy_nonoverlapping(src, uv_dst.add(row * w), w);
            }
        }
    }
    // Schwarz-Erkennung: 16×9-Raster + Mittelstreifen auf der Y-Ebene,
    // prozentualer Schwellwert (ein kleiner heller Cursor zaehlt nicht).
    // Read while the Media Foundation buffer is still locked.
    let is_black = if !dst_ptr.is_null() && w > 0 && h > 0 {
        let y = std::slice::from_raw_parts(dst_ptr as *const u8, w * h);
        crate::luma::y_is_black(y, w, h)
    } else {
        false
    };
    let _ = buffer.Unlock();
    context.Unmap(staging, 0);
    buffer.SetCurrentLength(len as u32)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buffer)?;
    Ok((sample, buffer, is_black))
}
