//! Memory accounting for the diagnostics log line (log only, no UI).
//!
//! The capture and encoder threads publish their buffer sizes here; the
//! engine publishes ring sizes through `Status`; the UI adds its thumbnail,
//! player and watch-folder numbers and writes one log line per minute.

use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
pub struct MemCounters {
    /// NV12 render target texture of the capture pipeline.
    pub capture_nv12: AtomicUsize,
    /// CPU-readable staging texture of the capture pipeline.
    pub capture_staging: AtomicUsize,
    /// WGC frame pool textures (pool size x source pixels x BGRA).
    pub capture_wgc_pool: AtomicUsize,
    /// Number of WGC pool textures.
    pub capture_wgc_textures: AtomicUsize,
    /// Last frame buffer kept for repeated frames (MF system memory buffer).
    pub capture_last_frame: AtomicUsize,
    /// Frames queued between capture and encoder (channel + pending queue).
    pub encoder_queue_frames: AtomicUsize,
    /// Bytes of those queued frames (NV12 frame size each).
    pub encoder_queue_bytes: AtomicUsize,
    /// Output sample buffer of the video encoder (MF memory buffer).
    pub encoder_output_buffer: AtomicUsize,
}

impl MemCounters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(slot: &AtomicUsize, value: usize) {
        slot.store(value, Ordering::Relaxed);
    }

    pub fn get(slot: &AtomicUsize) -> usize {
        slot.load(Ordering::Relaxed)
    }
}
