//! Media-Foundation-Reader (Video, Hardware-Decode, Stream-Auswahl).

use super::prelude::*;
use super::VIDEO_STREAM;

pub(super) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) unsafe fn create_d3d_device() -> Result<ID3D11Device> {
    let levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device: Option<ID3D11Device> = None;
    let mut level = D3D_FEATURE_LEVEL_11_0;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        windows::Win32::Foundation::HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        Some(&levels),
        D3D11_SDK_VERSION,
        Some(&mut device),
        Some(&mut level),
        None,
    )
    .context("D3D11-Geraet fuer Hardware-Decode fehlgeschlagen")?;
    device.ok_or_else(|| anyhow!("D3D11Device fehlt"))
}

/// Haelt D3D11-Geraet und DXGI-Geraetemanager am Leben, solange der Reader
/// fuer Hardware-Decode benutzt wird.
pub(crate) struct ReaderKeep {
    _device: Option<ID3D11Device>,
    _manager: Option<IMFDXGIDeviceManager>,
}

/// Erzeugt einen Quell-Reader fuer den Videostream. Mit `with_d3d` wird ein
/// D3D11-Geraetemanager gesetzt (Hardware-Decode); Ausgabe ist RGB32 im
/// Systemspeicher.
pub(super) unsafe fn create_video_reader(
    path: &Path,
    with_d3d: bool,
) -> Result<(IMFSourceReader, bool, ReaderKeep)> {
    let url = wide(&path.to_string_lossy());
    let mut attrs_opt: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs_opt, 4)?;
    let attrs = attrs_opt.ok_or_else(|| anyhow!("Attribute fehlen"))?;
    // Nur EIN Flag setzen: ENABLE_VIDEO_PROCESSING und
    // ENABLE_ADVANCED_VIDEO_PROCESSING zusammen lassen
    // MFCreateSourceReaderFromURL mit 0x80070057 scheitern. Das Advanced-Flag
    // allein macht die Skalierung auf die Zielgroesse (RGB32).
    let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1);
    let mut hw = false;
    let mut _device_keep: Option<ID3D11Device> = None;
    let mut _manager_keep: Option<IMFDXGIDeviceManager> = None;
    if with_d3d {
        let device = create_d3d_device()?;
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)
            .context("MFCreateDXGIDeviceManager fehlgeschlagen")?;
        let manager = manager.ok_or_else(|| anyhow!("DXGI-Geraetemanager fehlt"))?;
        manager
            .ResetDevice(&device, token)
            .context("DXGI-Geraetemanager ResetDevice fehlgeschlagen")?;
        let unk: IUnknown = device.cast()?;
        let mgr_unk: IUnknown = manager.cast()?;
        attrs
            .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &mgr_unk)
            .context("D3D-Manager konnte nicht gesetzt werden")?;
        let _ = unk;
        hw = true;
        _device_keep = Some(device);
        _manager_keep = Some(manager);
    }
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs)
        .context("MP4 konnte nicht geoeffnet werden")?;
    // Nur den Videostream auswaehlen; der Ton wird getrennt vorab dekodiert.
    let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    reader
        .SetStreamSelection(VIDEO_STREAM, true)
        .context("Videostream konnte nicht ausgewaehlt werden")?;
    // Ausgabe: dekodiertes Bild als RGB32 (BGRA) in den Speicher.
    let mt: IMFMediaType = MFCreateMediaType()?;
    mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader
        .SetCurrentMediaType(VIDEO_STREAM, None, &mt)
        .context("RGB32-Ausgabe konnte nicht gesetzt werden")?;
    Ok((
        reader,
        hw,
        ReaderKeep {
            _device: _device_keep,
            _manager: _manager_keep,
        },
    ))
}

/// Liest die aktuelle Bildgroesse des Videostreams.
pub(super) unsafe fn video_dimensions(reader: &IMFSourceReader) -> Result<(u32, u32)> {
    let mt = reader.GetCurrentMediaType(VIDEO_STREAM)?;
    let size = mt.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
    let w = (size >> 32) as u32;
    let h = (size & 0xffff_ffff) as u32;
    if w == 0 || h == 0 {
        return Err(anyhow!("Bildgroesse unbekannt"));
    }
    Ok((w, h))
}
