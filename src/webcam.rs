//! Webcam overlay: a small camera picture is composited into each recorded
//! NV12 frame before the H.264 encoder sees it. No overlay window, no hook,
//! no cloud. The camera thread runs only while the video pipeline (clip ring
//! buffer or long recording) is active and the setting is on.

use std::sync::{Arc, Mutex};

/// Camera picture in NV12, already scaled to the overlay rectangle.
#[derive(Debug, Clone)]
pub struct CameraFrame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub uv: Vec<u8>,
}

pub type SharedCamera = Arc<Mutex<Option<CameraFrame>>>;

/// Position and size of the webcam picture inside the video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebcamStatus {
    Off,
    Starting,
    Connected,
    NoCamera,
    InUse,
}

/// Status line for Settings. Pure function, easy to test.
pub fn status_text(enabled: bool, has_camera: bool, status: WebcamStatus) -> String {
    if !enabled {
        return "Webcam: off".to_string();
    }
    if !has_camera || status == WebcamStatus::NoCamera {
        return "Webcam: no camera found".to_string();
    }
    match status {
        WebcamStatus::Connected => "Webcam: connected".to_string(),
        WebcamStatus::InUse => "Webcam: camera in use".to_string(),
        WebcamStatus::Starting => "Webcam: starting…".to_string(),
        WebcamStatus::Off | WebcamStatus::NoCamera => "Webcam: off".to_string(),
    }
}

/// Size preset as percentage of the video height. Width is always 4:3.
pub fn size_fraction(size: &str) -> u32 {
    match size {
        "small" => 20,
        "large" => 33,
        _ => 26,
    }
}

fn even_floor(v: u32) -> u32 {
    v & !1
}

/// Computes an even-aligned overlay rectangle for the given corner. Margin
/// scales with the overlay size (10 %, at least 8 px) and all values stay
/// inside the frame, even for tiny frames.
pub fn overlay_rect(frame_w: u32, frame_h: u32, size: &str, corner: &str) -> OverlayRect {
    let fw = (frame_w.max(2)) & !1;
    let fh = (frame_h.max(2)) & !1;
    let pct = size_fraction(size);

    let max_h = even_floor(fh.saturating_sub(16)).max(2);
    let mut h = even_floor(fh * pct / 100).max(32).min(max_h);
    let max_w = even_floor(fw.saturating_sub(16)).max(2);
    let mut w = even_floor(h * 4 / 3).max(2);
    if w > max_w {
        w = max_w;
        h = even_floor(w * 3 / 4).max(2).min(max_h);
    }
    if h > max_h {
        h = max_h;
        w = even_floor(h * 4 / 3).max(2).min(max_w);
    }

    let margin = even_floor((h / 10).max(8));
    let mx = margin.min(even_floor(fw.saturating_sub(w)) / 2);
    let my = margin.min(even_floor(fh.saturating_sub(h)) / 2);
    let x = if corner.contains("right") {
        fw.saturating_sub(w).saturating_sub(mx)
    } else {
        mx
    };
    let y = if corner.contains("bottom") {
        fh.saturating_sub(h).saturating_sub(my)
    } else {
        my
    };
    OverlayRect {
        x: even_floor(x).min(fw.saturating_sub(w)),
        y: even_floor(y).min(fh.saturating_sub(h)),
        w: w.min(fw),
        h: h.min(fh),
    }
}

#[inline]
fn rgb_to_yuv(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (
        y.clamp(0, 255) as u8,
        u.clamp(0, 255) as u8,
        v.clamp(0, 255) as u8,
    )
}

fn bgra_len(sw: u32, sh: u32, stride: i32) -> Option<usize> {
    if sw == 0 || sh == 0 {
        return None;
    }
    let abs = stride.unsigned_abs() as usize;
    if abs < sw as usize * 4 {
        return None;
    }
    Some(abs * (sh as usize - 1) + sw as usize * 4)
}

#[inline]
fn bgra_pixel(src: &[u8], _sw: u32, sh: u32, stride: i32, x: u32, y: u32) -> (f32, f32, f32) {
    let abs = stride.unsigned_abs() as usize;
    let row = if stride < 0 {
        (sh - 1 - y) as usize
    } else {
        y as usize
    };
    let idx = row * abs + x as usize * 4;
    (src[idx + 2] as f32, src[idx + 1] as f32, src[idx] as f32)
}

#[allow(clippy::too_many_arguments)]
fn sample_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    stride: i32,
    fx: f32,
    fy: f32,
) -> (f32, f32, f32) {
    let fx = fx.clamp(0.0, sw.saturating_sub(1) as f32);
    let fy = fy.clamp(0.0, sh.saturating_sub(1) as f32);
    let x0 = fx.floor() as u32;
    let y0 = fy.floor() as u32;
    let x1 = (x0 + 1).min(sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let (r00, g00, b00) = bgra_pixel(src, sw, sh, stride, x0, y0);
    let (r10, g10, b10) = bgra_pixel(src, sw, sh, stride, x1, y0);
    let (r01, g01, b01) = bgra_pixel(src, sw, sh, stride, x0, y1);
    let (r11, g11, b11) = bgra_pixel(src, sw, sh, stride, x1, y1);
    let lerp = |a: f32, b: f32, c: f32, d: f32| {
        let top = a + (b - a) * tx;
        let bottom = c + (d - c) * tx;
        top + (bottom - top) * ty
    };
    (
        lerp(r00, r10, r01, r11),
        lerp(g00, g10, g01, g11),
        lerp(b00, b10, b01, b11),
    )
}

/// Converts a top-down (or bottom-up) 32-bit BGRA camera frame to a scaled
/// NV12 overlay frame. The source is center-cropped to the target aspect
/// (4:3), bilinear filtered, optionally mirrored and converted to BT.601
/// limited-range YUV.
#[allow(clippy::too_many_arguments)]
pub fn bgra_to_nv12_scaled(
    src: &[u8],
    sw: u32,
    sh: u32,
    stride: i32,
    tw: u32,
    th: u32,
    mirror: bool,
) -> Option<CameraFrame> {
    let tw = even_floor(tw.max(2));
    let th = even_floor(th.max(2));
    let need = bgra_len(sw, sh, stride)?;
    if src.len() < need {
        return None;
    }

    // Center-crop the source to the target aspect ratio.
    let tgt_aspect = tw as f32 / th as f32;
    let src_aspect = sw as f32 / sh as f32;
    let (cx, cy, cw, ch) = if src_aspect > tgt_aspect {
        let cw = sh as f32 * tgt_aspect;
        ((sw as f32 - cw) * 0.5, 0.0, cw, sh as f32)
    } else {
        let ch = sw as f32 / tgt_aspect;
        (0.0, (sh as f32 - ch) * 0.5, sw as f32, ch)
    };

    let mut y_plane = vec![0u8; (tw * th) as usize];
    let mut uv_plane = vec![0u8; (tw * th / 2) as usize];

    for oy in 0..th {
        // Bilinear source y for this destination row (pixel centers).
        let fy = cy + ((oy as f32 + 0.5) * ch / th as f32) - 0.5;
        for ox in 0..tw {
            let dx = if mirror { tw - 1 - ox } else { ox };
            let fx = cx + ((dx as f32 + 0.5) * cw / tw as f32) - 0.5;
            let (r, g, b) = sample_bilinear(src, sw, sh, stride, fx, fy);
            let (y, _, _) = rgb_to_yuv(r.round() as i32, g.round() as i32, b.round() as i32);
            y_plane[(oy * tw + ox) as usize] = y;
        }
    }
    for by in 0..(th / 2) {
        let fy = cy + (((by * 2) as f32 + 1.0) * ch / th as f32) - 0.5;
        for bx in 0..(tw / 2) {
            let out_x = if mirror {
                tw as f32 - 1.0 - (bx * 2) as f32
            } else {
                (bx * 2) as f32 + 1.0
            };
            let fx = cx + (out_x * cw / tw as f32) - 0.5;
            let (r, g, b) = sample_bilinear(src, sw, sh, stride, fx, fy);
            let (_, u, v) = rgb_to_yuv(r.round() as i32, g.round() as i32, b.round() as i32);
            let idx = ((by * tw / 2 + bx) * 2) as usize;
            uv_plane[idx] = u;
            uv_plane[idx + 1] = v;
        }
    }
    Some(CameraFrame {
        width: tw,
        height: th,
        y: y_plane,
        uv: uv_plane,
    })
}

/// Copies the camera NV12 frame into the existing NV12 video frame at the
/// overlay rectangle. Only the overlay rectangle is touched; the rest of the
/// game frame stays byte-identical before encoding.
pub fn blit_nv12(
    frame: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    rect: OverlayRect,
    cam: &CameraFrame,
) -> bool {
    if frame_w < 2 || frame_h < 2 || (frame_w & 1) != 0 || (frame_h & 1) != 0 {
        return false;
    }
    if rect.w != cam.width || rect.h != cam.height {
        return false;
    }
    if rect.w == 0 || rect.h == 0 || (rect.w & 1) != 0 || (rect.h & 1) != 0 {
        return false;
    }
    if (rect.x & 1) != 0 || (rect.y & 1) != 0 {
        return false;
    }
    if rect.x + rect.w > frame_w || rect.y + rect.h > frame_h {
        return false;
    }
    let fw = frame_w as usize;
    let fh = frame_h as usize;
    let need = fw * fh * 3 / 2;
    if frame.len() < need {
        return false;
    }
    if cam.y.len() < (rect.w * rect.h) as usize || cam.uv.len() < (rect.w * rect.h / 2) as usize {
        return false;
    }

    let rw = rect.w as usize;
    let rh = rect.h as usize;
    for row in 0..rh {
        let dst = (rect.y as usize + row) * fw + rect.x as usize;
        let src = row * rw;
        frame[dst..dst + rw].copy_from_slice(&cam.y[src..src + rw]);
    }
    let y_size = fw * fh;
    for row in 0..rh / 2 {
        let dst = y_size
            + (rect.y as usize / 2 + row) * fw
            + rect.x as usize;
        let src = row * rw;
        frame[dst..dst + rw].copy_from_slice(&cam.uv[src..src + rw]);
    }
    true
}

#[cfg(windows)]
pub use win::{list_cameras, start_overlay, WebcamComposite, WebcamOverlay};

#[cfg(not(windows))]
pub fn list_cameras() -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::config::Config;
    use crate::engine::SharedStatus;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};
    use windows::core::PWSTR;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

    const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    const CAM_FPS: u64 = 15;
    const RETRY: Duration = Duration::from_secs(5);

    fn set_status(status: &SharedStatus, value: WebcamStatus) {
        if let Ok(mut s) = status.lock() {
            if s.webcam != value {
                s.webcam = value;
            }
        }
    }

    fn set_status_log(status: &SharedStatus, value: WebcamStatus) -> bool {
        if let Ok(mut s) = status.lock() {
            if s.webcam == value {
                return false;
            }
            s.webcam = value;
            return true;
        }
        false
    }

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | lo as u64
    }

    fn unpack_u64(v: u64) -> (u32, u32) {
        ((v >> 32) as u32, v as u32)
    }

    unsafe fn device_activations() -> windows::core::Result<Vec<IMFActivate>> {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        MFEnumDeviceSources(&attrs, &mut ptr, &mut count)?;
        let mut out = Vec::new();
        if !ptr.is_null() {
            for i in 0..count as usize {
                let slot = &mut *ptr.add(i);
                if let Some(a) = slot.take() {
                    out.push(a);
                }
            }
            CoTaskMemFree(Some(ptr as *const c_void));
        }
        Ok(out)
    }

    unsafe fn friendly_name(act: &IMFActivate) -> String {
        let mut pw = PWSTR::null();
        let mut len: u32 = 0;
        if act
            .GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut pw, &mut len)
            .is_err()
            || pw.0.is_null()
        {
            return String::new();
        }
        let mut n = 0usize;
        while *pw.0.add(n) != 0 {
            n += 1;
        }
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(pw.0, n));
        CoTaskMemFree(Some(pw.0 as *const c_void));
        name
    }

    pub fn list_cameras() -> Vec<String> {
        unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            let acts = match device_activations() {
                Ok(a) => a,
                Err(_) => return Vec::new(),
            };
            let mut names: Vec<String> = Vec::new();
            for a in &acts {
                let name = friendly_name(a);
                if !name.is_empty() && !names.iter().any(|x| x == &name) {
                    names.push(name);
                }
            }
            names
        }
    }

    /// Closed camera and reader. Dropping it releases the camera.
    struct OpenCamera {
        reader: IMFSourceReader,
        width: u32,
        height: u32,
        stride: i32,
        _source: IMFMediaSource,
        name: String,
    }

    enum OpenError {
        NoCamera,
        Failed(String),
    }

    unsafe fn request_type(
        reader: &IMFSourceReader,
        size: Option<(u32, u32)>,
        fps: bool,
    ) -> windows::core::Result<()> {
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        if let Some((w, h)) = size {
            mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(w, h))?;
        }
        if fps {
            mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(CAM_FPS as u32, 1))?;
        }
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        reader.SetCurrentMediaType(STREAM, None, &mt)
    }

    fn open_camera(device: &str) -> Result<OpenCamera, OpenError> {
        unsafe {
            let acts = device_activations().map_err(|e| OpenError::Failed(format!("{e}")))?;
            if acts.is_empty() {
                return Err(OpenError::NoCamera);
            }
            let names: Vec<String> = acts.iter().map(|a| friendly_name(a)).collect();
            let mut idx = 0usize;
            if !device.trim().is_empty() {
                if let Some(i) = names
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(device.trim()))
                {
                    idx = i;
                }
            }
            let act = &acts[idx];
            let source: IMFMediaSource = act
                .ActivateObject()
                .map_err(|e| OpenError::Failed(format!("{e}")))?;

            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2).map_err(|e| OpenError::Failed(format!("{e}")))?;
            let attrs = attrs.ok_or_else(|| OpenError::Failed("no attributes".into()))?;
            let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs)
                .map_err(|e| OpenError::Failed(format!("{e}")))?;
            reader
                .SetStreamSelection(STREAM, true)
                .map_err(|e| OpenError::Failed(format!("{e}")))?;

            let mut last_err = String::new();
            let mut ok = false;
            for (size, fps) in [
                (Some((320u32, 240u32)), true),
                (Some((640, 480)), true),
                (Some((320, 240)), false),
                (Some((640, 480)), false),
                (None, true),
                (None, false),
            ] {
                match request_type(&reader, size, fps) {
                    Ok(()) => {
                        ok = true;
                        break;
                    }
                    Err(e) => last_err = format!("{e}"),
                }
            }
            if !ok {
                return Err(OpenError::Failed(format!(
                    "camera format could not be set: {last_err}"
                )));
            }

            let cur = reader
                .GetCurrentMediaType(STREAM)
                .map_err(|e| OpenError::Failed(format!("{e}")))?;
            let (width, height) =
                unpack_u64(cur.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(pack_u64(320, 240)));
            let width = width.max(2) & !1;
            let height = height.max(2) & !1;
            let mut stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(0) as i32;
            if stride == 0 {
                stride = (width * 4) as i32;
            }
            let name = names
                .get(idx)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| "Camera".to_string());
            Ok(OpenCamera {
                reader,
                width,
                height,
                stride,
                _source: source,
                name,
            })
        }
    }

    fn sleep_sliced(stop: &AtomicBool, dur: Duration) {
        let end = Instant::now() + dur;
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= end {
                break;
            }
            thread::sleep((end - now).min(Duration::from_millis(50)));
        }
    }

    fn frame_from_sample(
        sample: &IMFSample,
        cam_w: u32,
        cam_h: u32,
        stride: i32,
        rect: OverlayRect,
        mirror: bool,
    ) -> Option<CameraFrame> {
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer().ok()?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len: u32 = 0;
            buffer.Lock(&mut ptr, Some(&mut len), None).ok()?;
            let result = if ptr.is_null() || len == 0 {
                None
            } else {
                let data = std::slice::from_raw_parts(ptr, len as usize);
                bgra_to_nv12_scaled(data, cam_w, cam_h, stride, rect.w, rect.h, mirror)
            };
            let _ = buffer.Unlock();
            result
        }
    }

    fn read_loop(
        cam: &OpenCamera,
        rect: OverlayRect,
        mirror: bool,
        shared: &SharedCamera,
        stop: &AtomicBool,
    ) -> Option<String> {
        let mut next_due = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let mut flags: u32 = 0;
            let mut sample: Option<IMFSample> = None;
            if let Err(e) = unsafe {
                cam.reader
                    .ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))
            } {
                return Some(format!("{e}"));
            }
            if flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                return Some("camera stream error".into());
            }
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                return Some("camera stream ended".into());
            }
            if let Some(sample) = sample {
                if let Some(frame) = frame_from_sample(
                    &sample,
                    cam.width,
                    cam.height,
                    cam.stride,
                    rect,
                    mirror,
                ) {
                    if let Ok(mut g) = shared.lock() {
                        *g = Some(frame);
                    }
                }
            }
            // Read at most 15 fps even when the camera delivers more frames.
            next_due += Duration::from_millis(1000 / CAM_FPS);
            let now = Instant::now();
            if next_due > now {
                sleep_sliced(stop, next_due - now);
            } else {
                next_due = now;
            }
        }
        None
    }

    fn worker_loop(
        device: String,
        rect: OverlayRect,
        mirror: bool,
        shared: SharedCamera,
        stop: Arc<AtomicBool>,
        status: SharedStatus,
    ) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        }
        let mut warned = false;
        while !stop.load(Ordering::Relaxed) {
            match open_camera(&device) {
                Err(OpenError::NoCamera) => {
                    if set_status_log(&status, WebcamStatus::NoCamera) {
                        crate::log::info("Webcam overlay: no camera found.");
                    }
                    break;
                }
                Err(OpenError::Failed(e)) => {
                    if set_status_log(&status, WebcamStatus::InUse) && !warned {
                        crate::log::warn(&format!(
                            "Webcam overlay: camera is in use or could not be opened ({e}); retrying."
                        ));
                    }
                    warned = true;
                    sleep_sliced(&stop, RETRY);
                }
                Ok(cam) => {
                    warned = false;
                    set_status(&status, WebcamStatus::Starting);
                    crate::log::info(&format!(
                        "Webcam overlay: connected to '{}' ({}x{} camera -> {}x{} at {},{} in corner, mirror {}).",
                        cam.name,
                        cam.width,
                        cam.height,
                        rect.w,
                        rect.h,
                        rect.x,
                        rect.y,
                        if mirror { "on" } else { "off" }
                    ));
                    set_status(&status, WebcamStatus::Connected);
                    let lost = read_loop(&cam, rect, mirror, &shared, &stop);
                    drop(cam);
                    if let Ok(mut g) = shared.lock() {
                        *g = None;
                    }
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if set_status_log(&status, WebcamStatus::InUse) {
                        crate::log::warn(&format!(
                            "Webcam overlay: camera stopped ({}); retrying.",
                            lost.unwrap_or_else(|| "stream ended".into())
                        ));
                    }
                    sleep_sliced(&stop, RETRY);
                }
            }
        }
        unsafe {
            let _ = MFShutdown();
        }
    }

    /// Shared handle for compositing in the video encoder thread.
    #[derive(Clone)]
    pub struct WebcamComposite {
        camera: SharedCamera,
        rect: OverlayRect,
    }

    impl WebcamComposite {
        /// Paints the latest camera frame into the NV12 sample in place.
        pub fn apply(&self, sample: &IMFSample, frame_w: u32, frame_h: u32) {
            let Ok(guard) = self.camera.lock() else {
                return;
            };
            let Some(cam) = guard.as_ref() else {
                return;
            };
            if cam.width != self.rect.w || cam.height != self.rect.h {
                return;
            }
            unsafe {
                let Ok(buffer) = sample.GetBufferByIndex(0) else {
                    return;
                };
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut len: u32 = 0;
                if buffer.Lock(&mut ptr, Some(&mut len), None).is_err() {
                    return;
                }
                if !ptr.is_null() {
                    let data = std::slice::from_raw_parts_mut(ptr, len as usize);
                    let _ = blit_nv12(data, frame_w, frame_h, self.rect, cam);
                }
                let _ = buffer.Unlock();
            }
        }
    }

    /// Camera thread owned by one active video pipeline.
    pub struct WebcamOverlay {
        stop: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
        camera: SharedCamera,
        rect: OverlayRect,
        status: SharedStatus,
    }

    impl WebcamOverlay {
        pub fn composite(&self) -> WebcamComposite {
            WebcamComposite {
                camera: self.camera.clone(),
                rect: self.rect,
            }
        }

        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
            if let Ok(mut g) = self.camera.lock() {
                *g = None;
            }
            set_status(&self.status, WebcamStatus::Off);
            crate::log::info("Webcam overlay: stopped.");
        }
    }

    pub fn start_overlay(
        config: &Config,
        frame_w: u32,
        frame_h: u32,
        status: SharedStatus,
    ) -> Option<WebcamOverlay> {
        if !config.webcam_overlay {
            return None;
        }
        let rect = overlay_rect(frame_w, frame_h, &config.webcam_size, &config.webcam_corner);
        let camera: SharedCamera = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let device = config.webcam_device.clone();
        let mirror = config.webcam_mirror;
        let camera_thread = camera.clone();
        let stop_thread = stop.clone();
        let status_thread = status.clone();
        let status_panic = status.clone();
        let join = match thread::Builder::new()
            .name("saintclip-webcam".into())
            .spawn(move || {
                crate::log::guard_worker(
                    "saintclip-webcam",
                    |msg| {
                        crate::log::warn(&format!(
                            "Webcam overlay worker stopped after a panic: {msg}"
                        ));
                        set_status(&status_panic, WebcamStatus::InUse);
                    },
                    || worker_loop(device, rect, mirror, camera_thread, stop_thread, status_thread),
                );
            }) {
            Ok(j) => j,
            Err(e) => {
                crate::log::warn(&format!("Webcam overlay thread could not be started: {e}"));
                set_status(&status, WebcamStatus::InUse);
                return None;
            }
        };
        set_status(&status, WebcamStatus::Starting);
        Some(WebcamOverlay {
            stop,
            join: Some(join),
            camera,
            rect,
            status,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bgra(w: u32, h: u32, px: impl Fn(u32, u32) -> (u8, u8, u8)) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = px(x, y);
                out.extend_from_slice(&[b, g, r, 255]);
            }
        }
        out
    }

    #[test]
    fn corners_and_sizes_are_even_and_inside() {
        let fw = 1920;
        let fh = 1080;
        let small = overlay_rect(fw, fh, "small", "top_left");
        let medium = overlay_rect(fw, fh, "medium", "top_right");
        let large = overlay_rect(fw, fh, "large", "bottom_left");
        assert!(small.w < medium.w && medium.w < large.w);
        assert!(small.h < medium.h && medium.h < large.h);
        for (rect, corner) in [
            (small, "top_left"),
            (medium, "top_right"),
            (large, "bottom_left"),
            (overlay_rect(fw, fh, "medium", "bottom_right"), "bottom_right"),
        ] {
            assert!(rect.w % 2 == 0 && rect.h % 2 == 0);
            assert!(rect.x % 2 == 0 && rect.y % 2 == 0);
            assert!(rect.x + rect.w <= fw && rect.y + rect.h <= fh);
            assert!((rect.w as i32 - (rect.h * 4 / 3) as i32).abs() <= 2);
            match corner {
                "top_left" => {
                    assert!(rect.x < fw / 4 && rect.y < fh / 4);
                }
                "top_right" => {
                    assert!(rect.x > fw / 2 && rect.y < fh / 4);
                    assert_eq!(rect.y, fw - (rect.x + rect.w));
                }
                "bottom_left" => {
                    assert!(rect.x < fw / 4 && rect.y > fh / 2);
                    assert_eq!(rect.x, fh - (rect.y + rect.h));
                }
                "bottom_right" => {
                    assert!(rect.x > fw / 2 && rect.y > fh / 2);
                    assert_eq!(fw - (rect.x + rect.w), fh - (rect.y + rect.h));
                }
                _ => {}
            }
        }
        // Smaller frames never overflow.
        for (w, h) in [(320, 240), (640, 360), (64, 36), (4, 4)] {
            let r = overlay_rect(w, h, "large", "bottom_right");
            assert!(r.x + r.w <= w && r.y + r.h <= h);
            assert!(r.w % 2 == 0 && r.h % 2 == 0);
        }
    }

    #[test]
    fn size_fraction_and_margin_scale() {
        assert!(size_fraction("small") < size_fraction("medium"));
        assert!(size_fraction("medium") < size_fraction("large"));
        let a = overlay_rect(1920, 1080, "small", "top_left");
        let b = overlay_rect(1920, 1080, "large", "top_left");
        assert!(b.x > a.x && b.y > a.y, "margin grows with overlay size");
    }

    #[test]
    fn converts_bgra_to_nv12_and_mirrors() {
        // Left red, right blue.
        let src = bgra(2, 2, |x, _| if x == 0 { (255, 0, 0) } else { (0, 0, 255) });
        let normal = bgra_to_nv12_scaled(&src, 2, 2, 8, 2, 2, false).unwrap();
        let mirrored = bgra_to_nv12_scaled(&src, 2, 2, 8, 2, 2, true).unwrap();
        assert_eq!(normal.y.len(), 4);
        assert_eq!(normal.uv.len(), 2);
        assert!(normal.y[0] > normal.y[1], "red has higher luma than blue");
        assert_eq!(normal.y[0], mirrored.y[1]);
        assert_eq!(normal.y[1], mirrored.y[0]);
        assert_eq!(normal.uv, mirrored.uv);
    }

    #[test]
    fn scales_solid_color_and_handles_negative_stride() {
        let src = bgra(4, 4, |_, _| (20, 200, 40));
        let scaled = bgra_to_nv12_scaled(&src, 4, 4, 16, 8, 6, false).unwrap();
        assert_eq!((scaled.width, scaled.height), (8, 6));
        assert_eq!(scaled.y.len(), 48);
        assert_eq!(scaled.uv.len(), 24);
        assert!(scaled.y.iter().all(|&v| v == scaled.y[0]));
        assert!(scaled
            .uv
            .chunks_exact(2)
            .all(|p| p[0] == scaled.uv[0] && p[1] == scaled.uv[1]));

        // Bottom-up buffer (negative stride): memory row 0 is the bottom row.
        let mut bottom_up = Vec::new();
        for _ in 0..2 {
            bottom_up.extend_from_slice(&[255, 0, 0, 255]); // blue bottom row
        }
        for _ in 0..2 {
            bottom_up.extend_from_slice(&[0, 0, 255, 255]); // red top row
        }
        let f = bgra_to_nv12_scaled(&bottom_up, 2, 2, -8, 2, 2, false).unwrap();
        // Logical top row is the last memory row (blue), logical bottom is red.
        assert!(f.y[0] > f.y[2]);
    }

    #[test]
    fn blit_touches_only_overlay_rectangle() {
        let fw: u32 = 8;
        let fh: u32 = 6;
        let mut frame = vec![7u8; (fw * fh * 3 / 2) as usize];
        let cam = CameraFrame {
            width: 2,
            height: 2,
            y: vec![100, 101, 102, 103],
            uv: vec![110, 111],
        };
        let saved = frame.clone();
        assert!(!blit_nv12(
            &mut frame,
            fw,
            fh,
            OverlayRect { x: 1, y: 0, w: 2, h: 2 },
            &cam
        ));
        let r = OverlayRect { x: 4, y: 2, w: 2, h: 2 };
        assert!(blit_nv12(&mut frame, fw, fh, r, &cam));
        let fw = fw as usize;
        let fh = fh as usize;
        assert_eq!(frame[2 * fw + 4], 100);
        assert_eq!(frame[2 * fw + 5], 101);
        assert_eq!(frame[3 * fw + 4], 102);
        assert_eq!(frame[fw * fh + fw + 4], 110);
        assert_eq!(frame[fw * fh + fw + 5], 111);
        // Pixels outside the rectangle stay unchanged.
        assert_eq!(frame[0], saved[0]);
        assert_eq!(frame[5 * fw + 7], saved[5 * fw + 7]);
        assert_eq!(frame[fw * fh + 2 * fw + 7], saved[fw * fh + 2 * fw + 7]);
    }

    #[test]
    fn status_logic() {
        assert_eq!(status_text(false, true, WebcamStatus::Connected), "Webcam: off");
        assert_eq!(status_text(true, false, WebcamStatus::Off), "Webcam: no camera found");
        assert_eq!(status_text(true, true, WebcamStatus::NoCamera), "Webcam: no camera found");
        assert_eq!(status_text(true, true, WebcamStatus::Connected), "Webcam: connected");
        assert_eq!(status_text(true, true, WebcamStatus::InUse), "Webcam: camera in use");
        assert_eq!(status_text(true, true, WebcamStatus::Starting), "Webcam: starting…");
        assert_eq!(status_text(true, true, WebcamStatus::Off), "Webcam: off");
    }
}
