//! WGC-Framequelle (Monitor oder Fenster).

use super::prelude::*;

/// Number of textures in every WGC frame pool.
pub(super) const WGC_POOL_TEXTURES: i32 = 2;

/// WGC-Quelle: Monitor oder einzelnes Fenster (Fallback bei exklusivem
/// Fullscreen).
#[derive(Debug, Clone, Copy)]
pub(super) enum SourceTarget {
    Monitor(HMONITOR),
    Window(HWND),
}

/// Ein Monitor mit eigenem WGC-Framepool und Session.
///
/// The capture loop polls `TryGetNextFrame` on its own cadence, so no
/// `FrameArrived` handler is registered (a handler closure would keep a
/// sender alive and allocate one channel node per frame). Every frame is
/// closed explicitly so its pool buffer returns to the pool.
pub(super) struct FrameSource {
    pub(super) target: SourceTarget,
    pub(super) device_name: String,
    pub(super) item: GraphicsCaptureItem,
    pub(super) pool: Direct3D11CaptureFramePool,
    pub(super) session: GraphicsCaptureSession,
    /// Neuester WGC-Frame; bleibt offen, damit seine Textur bei statischem
    /// Desktop fuer weitere Frames wiederverwendet werden kann.
    pub(super) held: Option<Direct3D11CaptureFrame>,
    /// Groesse, mit der Pool und Session angelegt wurden (Geraetepixel).
    pub(super) pool_w: i32,
    pub(super) pool_h: i32,
    /// Logische Breite in der Komposition (Hoehe ist die des Hauptmonitors).
    pub(super) logical_w: u32,
    pub(super) logical_x: u32,
}

impl FrameSource {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create(
        interop: &IGraphicsCaptureItemInterop,
        target: SourceTarget,
        device_name: &str,
        winrt_device: &IDirect3DDevice,
        include_cursor: bool,
    ) -> Result<Self> {
        unsafe {
            let item: GraphicsCaptureItem = match target {
                SourceTarget::Monitor(hmon) => interop.CreateForMonitor(hmon),
                SourceTarget::Window(hwnd) => interop.CreateForWindow(hwnd),
            }
            .with_context(|| {
                format!("{device_name} could not be opened for capture")
            })?;
            let size = item.Size()?;
            let pw = size.Width.max(2);
            let ph = size.Height.max(2);
            // Two pool textures are enough for the polling capture loop (one
            // held frame, one upcoming). Each texture is a full BGRA monitor
            // picture, so the third texture was pure idle memory.
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                WGC_POOL_TEXTURES,
                SizeInt32 {
                    Width: pw,
                    Height: ph,
                },
            )
            .context("WGC frame pool could not be created")?;
            let session = pool.CreateCaptureSession(&item)?;
            // Gelber Rahmen (Windows 11) und Mauszeiger: Monitoraufnahme folgt
            // der Einstellung, die Spiel-Fensteraufnahme malt keinen Cursor ins
            // Bild (das Spiel blendet ihn im Gameplay selbst aus).
            let _ = session.SetIsBorderRequired(false);
            let cursor = match target {
                SourceTarget::Window(_) => false,
                SourceTarget::Monitor(_) => include_cursor,
            };
            let _ = session.SetIsCursorCaptureEnabled(cursor);
            session.StartCapture()?;
            Ok(Self {
                target,
                device_name: device_name.to_string(),
                item,
                pool,
                session,
                held: None,
                pool_w: pw,
                pool_h: ph,
                logical_w: 0,
                logical_x: 0,
            })
        }
    }

    /// Releases the WGC session, the pool and every checked-out frame.
    /// Safe to call more than once.
    pub(super) fn shutdown(&mut self) {
        if let Some(f) = self.held.take() {
            let _ = f.Close();
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }

    /// Holt den neuesten Frame. `Ok(true)` wenn ein neuer Frame gehalten wird,
    /// `Ok(false)` wenn nur der alte Frame weiterverwendet wird.
    pub(super) fn refresh(&mut self) -> Result<bool> {
        // Seitengroesse geaendert (Aufloesung/Fullscreen-Wechsel)? Dann neu aufbauen.
        let cur = self.item.Size()?;
        if cur.Width.max(2) != self.pool_w || cur.Height.max(2) != self.pool_h {
            return Ok(false);
        }
        let mut newest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            let content = f.ContentSize().unwrap_or(SizeInt32 {
                Width: self.pool_w,
                Height: self.pool_h,
            });
            if content.Width.max(2) != self.pool_w || content.Height.max(2) != self.pool_h {
                // Groesse hat sich mitten im Frame geaendert: alle Frames
                // schliessen und verwerfen, damit die Pool-Puffer zurueckkehren.
                let _ = f.Close();
                if let Some(old) = newest.take() {
                    let _ = old.Close();
                }
                return Ok(false);
            }
            if let Some(old) = newest.take() {
                let _ = old.Close();
            }
            newest = Some(f);
        }
        if let Some(f) = newest {
            if let Some(old) = self.held.take() {
                let _ = old.Close();
            }
            self.held = Some(f);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub(super) fn texture_of_held(&self) -> Result<ID3D11Texture2D> {
        let frame = self
            .held
            .as_ref()
            .ok_or_else(|| anyhow!("no WGC frame available"))?;
        unsafe {
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            let tex: ID3D11Texture2D = access.GetInterface()?;
            Ok(tex)
        }
    }
}
