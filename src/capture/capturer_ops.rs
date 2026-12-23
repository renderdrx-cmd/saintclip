//! Stream-Rechtecke und Zielgroesse des Videoprozessors.

use super::prelude::*;
use super::Capturer;

impl Capturer {
    /// Zielrechtecke (in Ausgabepixeln) und Quellrechtecke (in Quellpixeln)
    /// fuer alle Streams aus der aktuellen Komposition berechnen.
    fn stream_rects(&self, out_w: u32, out_h: u32) -> Vec<(RECT, RECT)> {
        self.sources
            .iter()
            .map(|src| {
                let sw = src.pool_w.max(2);
                let sh = src.pool_h.max(2);
                let src_rect = RECT {
                    left: 0,
                    top: 0,
                    right: sw,
                    bottom: sh,
                };
                let dst = if self.all_monitors {
                    let sx = |x: u32| -> i32 {
                        ((x as u64 * out_w as u64 + (self.composite_w as u64) / 2)
                            / self.composite_w.max(1) as u64) as i32
                    };
                    let left = sx(src.logical_x);
                    let right = sx(src.logical_x + src.logical_w).max(left + 2);
                    RECT {
                        left,
                        top: 0,
                        right,
                        bottom: out_h as i32,
                    }
                } else {
                    RECT {
                        left: 0,
                        top: 0,
                        right: out_w as i32,
                        bottom: out_h as i32,
                    }
                };
                // Single monitor: optional centered crop to the configured
                // aspect ratio. The crop is applied to the SOURCE rect only;
                // the dest rect always covers the full output texture.
                let src_rect = if self.all_monitors {
                    src_rect
                } else {
                    let mut cw = sw;
                    let mut ch = sh;
                    if let Some((aw, ah)) = self.aspect {
                        if cw as i64 * ah as i64 > ch as i64 * aw as i64 {
                            cw = (((ch as i64) * aw as i64) / ah as i64).max(2) as i32;
                        } else {
                            ch = (((cw as i64) * ah as i64) / aw as i64).max(2) as i32;
                        }
                    }
                    cw = (cw & !1).clamp(2, sw);
                    ch = (ch & !1).clamp(2, sh);
                    let left = ((sw - cw) / 2) & !1;
                    let top = ((sh - ch) / 2) & !1;
                    RECT {
                        left,
                        top,
                        right: (left + cw).min(sw),
                        bottom: (top + ch).min(sh),
                    }
                };
                (src_rect, dst)
            })
            .collect()
    }
    /// Legt Videoprozessor und NV12-Texturen auf die Zielgroesse aus.
    pub(super) fn configure_output(&mut self, width: u32, height: u32) -> Result<()> {
        let width = width & !1;
        let height = height & !1;
        if width < 2 || height < 2 {
            bail!("invalid target resolution: {width}x{height}");
        }
        unsafe {
            let max_w = self.sources.iter().map(|s| s.pool_w as u32).max().unwrap_or(2).max(2);
            let max_h = self.sources.iter().map(|s| s.pool_h as u32).max().unwrap_or(2).max(2);
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
                InputWidth: max_w,
                InputHeight: max_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let processor_enum = self
                .video_device
                .CreateVideoProcessorEnumerator(&content)
                .context("video processor enumerator (scaling) failed")?;
            let processor = self
                .video_device
                .CreateVideoProcessor(&processor_enum, 0)
                .context("video processor (scaling) failed")?;

            let dst_full = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            for (i, (src_rect, dst_rect)) in self.stream_rects(width, height).iter().enumerate() {
                self.video_context
                    .VideoProcessorSetStreamFrameFormat(&processor, i as u32, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
                self.video_context
                    .VideoProcessorSetStreamSourceRect(&processor, i as u32, true, Some(src_rect));
                self.video_context
                    .VideoProcessorSetStreamDestRect(&processor, i as u32, true, Some(dst_rect));
            }
            self.video_context
                .VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_full));

            let out_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut nv12: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&out_desc, None, Some(&mut nv12))
                .context("NV12 target texture could not be created")?;
            let mut staging: Option<ID3D11Texture2D> = None;
            let mut st_desc = out_desc;
            st_desc.Usage = D3D11_USAGE_STAGING;
            st_desc.BindFlags = 0;
            st_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            self.device
                .CreateTexture2D(&st_desc, None, Some(&mut staging))
                .context("NV12 staging texture could not be created")?;

            let nv12 = nv12.ok_or_else(|| anyhow!("NV12 texture missing"))?;
            // Ausgabe-View einmal erzeugen und fuer alle Frames wiederverwenden.
            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
            self.video_device
                .CreateVideoProcessorOutputView(&nv12, &processor_enum, &ov_desc, Some(&mut out_view))
                .context("video processor output view failed")?;
            self.nv12_texture = nv12;
            self.out_view = out_view;
            self.staging = staging.ok_or_else(|| anyhow!("staging texture missing"))?;
            self.processor = processor;
            self.processor_enum = processor_enum;
            self.width = width;
            self.height = height;
        }
        self.publish_mem();
        Ok(())
    }
}
