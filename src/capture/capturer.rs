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
    /// Shared memory counters for the diagnostics log line.
    pub(super) mem: Arc<crate::mem::MemCounters>,
}

impl Drop for Capturer {
    fn drop(&mut self) {
        // Close every WGC source even when the capture loop ended with an
        // error before its normal shutdown call.
        self.close();
    }
}

impl Capturer {
    pub(super) fn new(
        include_cursor: bool,
        monitor: i32,
        mem: Arc<crate::mem::MemCounters>,
    ) -> Result<Self> {
        unsafe { Self::new_inner(include_cursor, Some(monitor), None, mem) }
            .map_err(|e| anyhow!("{e:#}"))
    }

    /// Fallback: WGC-Fensteraufnahme eines einzelnen Fensters (exklusiver
    /// Fullscreen). Gleiche Pipeline wie die Monitoraufnahme, nur eine Quelle.
    pub(super) fn new_window(
        include_cursor: bool,
        hwnd: HWND,
        mem: Arc<crate::mem::MemCounters>,
    ) -> Result<Self> {
        unsafe { Self::new_inner(include_cursor, None, Some(hwnd), mem) }
            .map_err(|e| anyhow!("{e:#}"))
    }

    /// Publishes the texture sizes of this pipeline to the memory counters.
    pub(super) fn publish_mem(&self) {
        let nv12 = self.width as usize * self.height as usize * 3 / 2;
        crate::mem::MemCounters::set(&self.mem.capture_nv12, nv12);
        crate::mem::MemCounters::set(&self.mem.capture_staging, nv12);
        let pool_bytes: usize = self
            .sources
            .iter()
            .map(|s| s.pool_w.max(2) as usize * s.pool_h.max(2) as usize * 4)
            .sum::<usize>()
            * super::source::WGC_POOL_TEXTURES as usize;
        crate::mem::MemCounters::set(&self.mem.capture_wgc_pool, pool_bytes);
        crate::mem::MemCounters::set(
            &self.mem.capture_wgc_textures,
            self.sources.len() * super::source::WGC_POOL_TEXTURES as usize,
        );
    }

    /// Clears the capture counters when this pipeline stops.
    pub(super) fn clear_mem(&self) {
        let m = &self.mem;
        crate::mem::MemCounters::set(&m.capture_nv12, 0);
        crate::mem::MemCounters::set(&m.capture_staging, 0);
        crate::mem::MemCounters::set(&m.capture_wgc_pool, 0);
        crate::mem::MemCounters::set(&m.capture_wgc_textures, 0);
        crate::mem::MemCounters::set(&m.capture_last_frame, 0);
    }
}
