//! Media-Foundation-Reader (Video, Hardware-Decode, Stream-Auswahl).

use super::prelude::*;
use super::VIDEO_STREAM;

pub(super) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Meldet einen gescheiterten Media-Foundation-Schritt mit HRESULT ins Log.
pub(super) fn step_fail(step: &str, e: windows::core::Error) -> anyhow::Error {
    log::warn(&format!(
        "Player: Schritt '{step}' fehlgeschlagen: {e} (HRESULT 0x{:08X})",
        e.code().0 as u32
    ));
    anyhow!("{step}: {e}")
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
    .map_err(|e| step_fail("D3D11CreateDevice (VIDEO_SUPPORT)", e))?;
    let device = device.ok_or_else(|| anyhow!("D3D11Device fehlt"))?;
    // Media-Foundation-Decoder laufen multithreaded: D3D11-Geraet muss
    // gegen gleichzeitige Zugriffe geschuetzt sein (Doku zu DXVA/D3D11).
    match device.cast::<ID3D11Multithread>() {
        Ok(mt) => {
            let prev = mt.SetMultithreadProtected(BOOL(1));
            log::info(&format!(
                "Player: HW-Decode: D3D11-Geraet erstellt (Feature-Level 0x{:X}), SetMultithreadProtected(TRUE) ok (vorher {}).",
                level.0,
                prev.as_bool()
            ));
        }
        Err(e) => log::warn(&format!(
            "Player: HW-Decode: ID3D11Multithread nicht verfuegbar: {e} (HRESULT 0x{:08X})",
            e.code().0 as u32
        )),
    }
    Ok(device)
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
            .map_err(|e| step_fail("MFCreateDXGIDeviceManager", e))?;
        let manager = manager.ok_or_else(|| anyhow!("DXGI-Geraetemanager fehlt"))?;
        manager
            .ResetDevice(&device, token)
            .map_err(|e| step_fail("IMFDXGIDeviceManager::ResetDevice", e))?;
        let mgr_unk: IUnknown = manager
            .cast()
            .map_err(|e| step_fail("IMFDXGIDeviceManager als IUnknown", e))?;
        attrs
            .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &mgr_unk)
            .map_err(|e| step_fail("SetUnknown(MF_SOURCE_READER_D3D_MANAGER)", e))?;
        // Hardware-Decoder (DXVA) und GPU-Videoprozessor erlauben; DXVA nicht
        // abschalten. Beide Flags fuer Video-Processing bleiben getrennt:
        // nur das Advanced-Flag ist gesetzt (beide zusammen = E_INVALIDARG).
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
        let _ = attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 0);
        log::info(
            "Player: HW-Decode: DXGI-Geraetemanager bereit, ResetDevice ok, MF_SOURCE_READER_D3D_MANAGER gesetzt.",
        );
        hw = true;
        _device_keep = Some(device);
        _manager_keep = Some(manager);
    }
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs)
        .map_err(|e| step_fail("MFCreateSourceReaderFromURL", e))?;
    // Nur den Videostream auswaehlen; der Ton wird getrennt vorab dekodiert.
    let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    reader
        .SetStreamSelection(VIDEO_STREAM, true)
        .map_err(|e| step_fail("SetStreamSelection(VIDEO_STREAM)", e))?;
    // Ausgabe: dekodiertes Bild als RGB32 (BGRA) in den Speicher.
    let mt: IMFMediaType = MFCreateMediaType()?;
    mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader
        .SetCurrentMediaType(VIDEO_STREAM, None, &mt)
        .map_err(|e| step_fail("SetCurrentMediaType(VIDEO, RGB32)", e))?;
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
