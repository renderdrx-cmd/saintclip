//! D3D11-Geraeteerstellung fuer die Aufnahme.

use super::prelude::*;
use super::Capturer;

impl Capturer {
    pub(super) unsafe fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        let attempts: [(D3D_DRIVER_TYPE, D3D11_CREATE_DEVICE_FLAG, &str); 2] = [
            (
                D3D_DRIVER_TYPE_HARDWARE,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                "Hardware",
            ),
            (
                D3D_DRIVER_TYPE_WARP,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                "WARP",
            ),
        ];
        let mut last_err = None;
        for (driver, flags, name) in attempts {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut level = D3D_FEATURE_LEVEL_11_0;
            let res = D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut level),
                Some(&mut context),
            );
            match res {
                Ok(()) => {
                    let device = device.ok_or_else(|| anyhow!("D3D11Device fehlt"))?;
                    let context = context.ok_or_else(|| anyhow!("D3D11DeviceContext fehlt"))?;
                    log::info(&format!("D3D11-Geraet erstellt: {name}"));
                    return Ok((device, context));
                }
                Err(e) => {
                    last_err = Some(anyhow!("D3D11 ({name}) fehlgeschlagen: {e}"));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("D3D11-Geraet konnte nicht erstellt werden")))
    }
}
