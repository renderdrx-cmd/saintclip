//! WGC + D3D11-Zustand des Capture-Threads.

use super::prelude::*;
use super::source::FrameSource;

/// WGC + D3D11-Zustand des Capture-Threads.
///
/// Drop order matters: WGC sources (frames, sessions, pools) drop before the
/// WinRT/D3D devices they were created on, and `Drop` closes every source
/// explicitly so error paths cannot leak a capture session.
pub(super) struct Capturer {
    pub(super) sources: Vec<FrameSource>,
    pub(super) interop: IGraphicsCaptureItemInterop,
    pub(super) winrt_device: IDirect3DDevice,
    pub(super) device: ID3D11Device,
    pub(super) context: ID3D11DeviceContext,
    pub(super) video_device: ID3D11VideoDevice,
    pub(super) video_context: ID3D11VideoContext,
    pub(super) processor: ID3D11VideoProcessor,
    pub(super) processor_enum: ID3D11VideoProcessorEnumerator,
    pub(super) nv12_texture: ID3D11Texture2D,
    pub(super) out_view: Option<ID3D11VideoProcessorOutputView>,
    pub(super) staging: ID3D11Texture2D,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) source_width: u32,
    pub(super) source_height: u32,
    pub(super) composite_w: u32,
    pub(super) composite_h: u32,
    pub(super) all_monitors: bool,
    pub(super) include_cursor: bool,
    /// Optional output aspect ratio (width, height) for a centered crop.
    pub(super) aspect: Option<(u32, u32)>,
    /// True when the encoder modifies the frame buffer (webcam or input
    /// overlay). Then a repeated frame needs its own copied buffer; without
    /// overlays the last buffer is reused as-is while the picture is static.
    pub(super) force_render: bool,
    pub(super) label: String,
}

impl Drop for Capturer {
    fn drop(&mut self) {
        // Close every WGC source even when the capture loop ended with an
        // error before its normal shutdown call.
        self.close();
    }
}

impl Capturer {
    pub(super) fn new(include_cursor: bool, monitor: i32) -> Result<Self> {
        unsafe { Self::new_inner(include_cursor, Some(monitor), None) }
            .map_err(|e| anyhow!("{e:#}"))
    }

    /// Fallback: WGC-Fensteraufnahme eines einzelnen Fensters (exklusiver
    /// Fullscreen). Gleiche Pipeline wie die Monitoraufnahme, nur eine Quelle.
    pub(super) fn new_window(include_cursor: bool, hwnd: HWND) -> Result<Self> {
        unsafe { Self::new_inner(include_cursor, None, Some(hwnd)) }
            .map_err(|e| anyhow!("{e:#}"))
    }
}
