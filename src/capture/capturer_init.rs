//! Aufbau einer Aufnahmequelle (Monitor oder Fenster).

use super::prelude::*;
use super::source::{FrameSource, SourceTarget};
use super::helpers::monitors_with_handles;
use super::Capturer;
use super::*;

impl Capturer {
    pub(super) unsafe fn new_inner(
        include_cursor: bool,
        monitor: Option<i32>,
        window: Option<HWND>,
        mem: Arc<crate::mem::MemCounters>,
    ) -> Result<Self> {
        let (device, context) = Self::create_d3d_device()?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)?;
        let winrt_device: IDirect3DDevice = inspectable.cast()?;

        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .context("Windows Graphics Capture not available (Windows 10 1903+ required)")?;
        let mut all_monitors = false;
        let mut sources: Vec<FrameSource> = Vec::new();
        let label;
        let composite_h;
        let composite_w;
        if let Some(hwnd) = window {
            let mut src = FrameSource::create(
                &interop,
                SourceTarget::Window(hwnd),
                "Game window",
                &winrt_device,
                include_cursor,
            )
            .context("window could not be opened for capture")?;
            composite_h = even(src.pool_h as u32);
            src.logical_x = 0;
            src.logical_w = even(src.pool_w as u32);
            composite_w = even(src.pool_w as u32);
            label = "Game window".to_string();
            sources.push(src);
        } else {
            let monitor = monitor.unwrap_or(MONITOR_PRIMARY);
            let monitors = monitors_with_handles();
            if monitors.is_empty() {
                return Err(anyhow!("No monitor found for capture"));
            }
            let primary_idx = monitors.iter().position(|(_, m)| m.primary).unwrap_or(0);
            all_monitors = monitor == MONITOR_ALL;
            // Auswahl: alle Monitore oder genau einer (Standard: Hauptmonitor).
            let chosen: Vec<usize> = if all_monitors {
                (0..monitors.len()).collect()
            } else {
                vec![single_index(monitor, &monitors.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>())]
            };
            composite_h = if all_monitors {
                even(monitors[primary_idx].1.height)
            } else {
                even(monitors[chosen[0]].1.height)
            };
            let mut logical_x: u32 = 0;
            for &idx in &chosen {
                let (hmon, info) = &monitors[idx];
                let mut src = FrameSource::create(
                    &interop,
                    SourceTarget::Monitor(*hmon),
                    &info.device,
                    &winrt_device,
                    include_cursor,
                )
                .with_context(|| format!("monitor {} could not be started", idx + 1))?;
                if all_monitors {
                    src.logical_x = logical_x;
                    src.logical_w = scaled_width(
                        even(src.pool_w as u32),
                        even(src.pool_h as u32),
                        composite_h,
                    );
                    logical_x = logical_x.saturating_add(src.logical_w);
                } else {
                    src.logical_x = 0;
                    src.logical_w = even(src.pool_w as u32);
                }
                sources.push(src);
            }
            composite_w = if all_monitors {
                even(logical_x)
            } else {
                even(sources[0].pool_w as u32)
            };
            label = if all_monitors {
                format!("All monitors ({})", sources.len())
            } else {
                format!("Monitor {}", chosen[0] + 1)
            };
        }
        log::info(&format!(
            "WGC source: {} — {} stream(s), composition {}x{}",
            label,
            sources.len(),
            composite_w,
            composite_h
        ));

        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = context.cast()?;

        // Platzhalter; die eigentlichen Texturen haengen von der Zielgroesse ab
        // und werden in configure_output() erzeugt.
        let dummy = D3D11_TEXTURE2D_DESC {
            Width: 2,
            Height: 2,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut nv12_texture: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&dummy, None, Some(&mut nv12_texture))?;
        let mut staging_opt: Option<ID3D11Texture2D> = None;
        let mut staging_desc = dummy;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))?;

        let max_w = sources.iter().map(|s| s.pool_w as u32).max().unwrap_or(2).max(2);
        let max_h = sources.iter().map(|s| s.pool_h as u32).max().unwrap_or(2).max(2);
        // Videoprozessor mit Rohgroesse anlegen; configure_output setzt ihn neu.
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
            InputWidth: max_w,
            InputHeight: max_h,
            OutputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
            OutputWidth: composite_w,
            OutputHeight: composite_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let processor_enum = video_device.CreateVideoProcessorEnumerator(&content)?;
        let processor = video_device.CreateVideoProcessor(&processor_enum, 0)?;

        Ok(Self {
            device,
            context,
            video_device,
            video_context,
            processor,
            processor_enum,
            nv12_texture: nv12_texture.ok_or_else(|| anyhow!("NV12 texture missing"))?,
            out_view: None,
            staging: staging_opt.ok_or_else(|| anyhow!("staging texture missing"))?,
            width: composite_w,
            height: composite_h,
            source_width: composite_w,
            source_height: composite_h,
            composite_w,
            composite_h,
            all_monitors,
            sources,
            interop,
            winrt_device,
            include_cursor,
            aspect: None,
            force_render: false,
            label,
            mem,
        })
    }
}
