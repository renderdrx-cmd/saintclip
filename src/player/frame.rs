//! Videobild lesen und in BGRA umkopieren.

use super::prelude::*;
use super::VIDEO_STREAM;

/// Liest ein Sample und kopiert es als dicht gepacktes, von oben nach unten
/// gespeichertes BGRA-Bild. `Ok(None)` bedeutet Ende des Streams.
pub(super) unsafe fn read_video_frame(
    reader: &IMFSourceReader,
    w: u32,
    h: u32,
) -> Result<Option<(i64, Vec<u8>)>> {
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(
            VIDEO_STREAM,
            0,
            None,
            Some(&mut flags),
            Some(&mut ts),
            Some(&mut sample),
        )?;
        if let Some(sample) = sample {
            let buffer: IMFMediaBuffer = sample.ConvertToContiguousBuffer()?;
            let len = (w as usize) * (h as usize) * 4;
            let mut out = vec![0u8; len];
            let copied = copy_buffer_to_bgra(&buffer, w, h, &mut out);
            if copied {
                return Ok(Some((ts, out)));
            }
            continue;
        }
        if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            return Ok(None);
        }
        // Stream-Tick ohne Sample: weiterlesen.
    }
}

/// Kopiert einen RGB32-Puffer (mit moeglichem Zeilen-Padding oder negativer
/// Zeilenfolge) nach `out` (BGRA, dicht, oben zuerst).
pub(super) unsafe fn copy_buffer_to_bgra(
    buffer: &IMFMediaBuffer,
    w: u32,
    h: u32,
    out: &mut [u8],
) -> bool {
    let row_bytes = (w as usize) * 4;
    let hh = h as usize;
    if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        if buf2d.Lock2D(&mut ptr, &mut pitch).is_ok() {
            if !ptr.is_null() && pitch != 0 {
                let step = (pitch as isize).abs();
                // Lock2D liefert die erste Zeile; bei negativem Pitch liegt sie
                // am Ende des Puffers (unten zuerst).
                let base = if pitch < 0 {
                    ptr.offset(pitch as isize * (hh as isize - 1))
                } else {
                    ptr
                };
                for row in 0..hh {
                    let src = base.offset(row as isize * step);
                    std::ptr::copy_nonoverlapping(
                        src,
                        out.as_mut_ptr().add(row * row_bytes),
                        row_bytes,
                    );
                }
                let _ = buf2d.Unlock2D();
                return true;
            }
            let _ = buf2d.Unlock2D();
        }
    }
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    if buffer.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len)).is_err() || ptr.is_null() {
        return false;
    }
    let avail = cur_len.min(max_len) as usize;
    let tight = row_bytes * hh;
    if avail >= tight {
        std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), tight);
        let _ = buffer.Unlock();
        return true;
    }
    let _ = buffer.Unlock();
    // Puffer kuerzer als erwartet: nur volle Zeilen kopieren.
    false
}
