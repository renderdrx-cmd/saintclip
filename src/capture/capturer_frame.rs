//! Quellen-Neuaufbau und Frame-Auslesen.

use super::prelude::*;
use super::readback::read_back;
use super::source::SourceTarget;
use super::Capturer;

impl Capturer {
    /// Holt fuer alle Quellen die neuesten Frames, komponiert sie im
    /// Videoprozessor in die NV12-Textur und liest das Ergebnis einmal in den
    /// Systemspeicher. Liefert `None`, solange noch nicht alle Quellen einen
    /// Frame haben.
    pub(super) fn take_latest_frame(&mut self) -> Result<Option<(IMFSample, IMFMediaBuffer, bool, bool)>> {
        let mut any_fresh = false;
        for i in 0..self.sources.len() {
            match self.sources[i].refresh() {
                Ok(fresh) => {
                    any_fresh |= fresh;
                    // Groessenwechsel des Monitors (z. B. Fullscreen-Spiel)? Neu aufbauen.
                    // Ein winziges oder verschwundenes Spiel-Fenster (z. B. 160x28,
                    // minimiert) wird nie als neue Komposition uebernommen; der
                    // Fallback sucht stattdessen das passende Spiel-Fenster neu.
                    let target = self.sources[i].target;
                    let tiny_window = match target {
                        SourceTarget::Window(hwnd) => !crate::game::window_is_large_enough(hwnd),
                        SourceTarget::Monitor(_) => false,
                    };
                    let needs_rebuild = if tiny_window {
                        false
                    } else {
                        match self.sources[i].item.Size() {
                            Ok(sz) => {
                                sz.Width.max(2) != self.sources[i].pool_w
                                    || sz.Height.max(2) != self.sources[i].pool_h
                            }
                            Err(_) => true,
                        }
                    };
                    if needs_rebuild {
                        if let Err(e) = self.rebuild_source(i) {
                            log::warn(&format!(
                                "Capture: rebuild of '{}' failed: {e:#}",
                                self.sources[i].device_name
                            ));
                        }
                    }
                }
                Err(e) => {
                    // A recreated/disappeared game window is re-searched by the
                    // fallback instead of logging a failed rebuild every frame.
                    let gone_window = match self.sources[i].target {
                        SourceTarget::Window(hwnd) => {
                            !crate::game::window_is_large_enough(hwnd)
                        }
                        SourceTarget::Monitor(_) => false,
                    };
                    if !gone_window {
                        log::warn(&format!(
                            "Capture: frame from '{}' not readable ({e:#}); rebuilding.",
                            self.sources[i].device_name
                        ));
                        if let Err(e2) = self.rebuild_source(i) {
                            log::warn(&format!(
                                "Capture: rebuild of '{}' failed: {e2:#}",
                                self.sources[i].device_name
                            ));
                        }
                    }
                }
            }
        }
        if self.sources.iter().any(|s| s.held.is_none()) {
            return Ok(None);
        }
        // Static picture: no source produced a new frame. The capture loop
        // repeats the last buffer with a new timestamp anyway (pick_frame), so
        // skip the GPU composition and the copy into system memory. Only with
        // overlays (webcam, input overlay) the encoder changes the buffer, so a
        // repeated frame keeps its own copy there.
        if !any_fresh && !self.force_render {
            return Ok(None);
        }
        let render = (|| -> Result<(IMFSample, IMFMediaBuffer, bool, bool)> {
            let out_view = self
                .out_view
                .as_ref()
                .ok_or_else(|| anyhow!("video processor output view missing"))?;
            unsafe {
                // Pro Quelle eine Eingabe-View auf die gehaltene WGC-Textur.
                let mut views: Vec<ID3D11VideoProcessorInputView> = Vec::with_capacity(self.sources.len());
                for src in &self.sources {
                    let tex = src.texture_of_held()?;
                    let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                        FourCC: 0,
                        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPIV {
                                MipSlice: 0,
                                ArraySlice: 0,
                            },
                        },
                    };
                    let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
                    self.video_device
                        .CreateVideoProcessorInputView(&tex, &self.processor_enum, &iv_desc, Some(&mut in_view))
                        .context("video processor input view failed")?;
                    views.push(in_view.ok_or_else(|| anyhow!("input view missing"))?);
                }

                let mut streams: Vec<D3D11_VIDEO_PROCESSOR_STREAM> = views
                    .into_iter()
                    .map(|view| D3D11_VIDEO_PROCESSOR_STREAM {
                        Enable: BOOL(1),
                        OutputIndex: 0,
                        InputFrameOrField: 0,
                        PastFrames: 0,
                        FutureFrames: 0,
                        ppPastSurfaces: std::ptr::null_mut(),
                        pInputSurface: ManuallyDrop::new(Some(view)),
                        ppFutureSurfaces: std::ptr::null_mut(),
                        ppPastSurfacesRight: std::ptr::null_mut(),
                        pInputSurfaceRight: ManuallyDrop::new(None),
                        ppFutureSurfacesRight: std::ptr::null_mut(),
                    })
                    .collect();
                let blt = self.video_context.VideoProcessorBlt(
                    &self.processor,
                    out_view,
                    0,
                    &streams,
                );
                // COM-Referenzen aus ManuallyDrop freigeben.
                for stream in streams.iter_mut() {
                    let _ = ManuallyDrop::take(&mut stream.pInputSurface);
                    let _ = ManuallyDrop::take(&mut stream.pInputSurfaceRight);
                }
                blt.context("VideoProcessorBlt failed")?;

                let (sample, buffer, is_black) = read_back(
                    &self.context,
                    &self.staging,
                    &self.nv12_texture,
                    self.width,
                    self.height,
                )?;
                Ok((sample, buffer, any_fresh, is_black))
            }
        })();
        Ok(Some(render?))
    }
}
