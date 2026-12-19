//! Fallback bei schwarzen Frames (exklusiver Fullscreen): WGC-Fensteraufnahme
//! des Vordergrund-Spiel-Fensters und Rueckwechsel auf Monitor-WGC.

use super::helpers::capturer_has_picture;
use super::prelude::*;
use super::Capturer;

/// Umschalten auf WGC-Fensteraufnahme des Vordergrund-Spiel-Fensters, wenn
/// dieses ein echtes Bild liefert. Liefert true, wenn umgeschaltet wurde.
pub(super) fn try_window_fallback(
    capturer: &mut Capturer,
    include_cursor: bool,
    out_w: u32,
    out_h: u32,
) -> bool {
    let Some(hwnd) = crate::game::foreground_fullscreen_window() else {
        return false;
    };
    let aspect = capturer.aspect;
    match Capturer::new_window(include_cursor, hwnd)
        .and_then(|mut c| {
            c.aspect = aspect;
            c.configure_output(out_w, out_h)?;
            Ok(c)
        })
    {
        Ok(mut cand) => {
            if capturer_has_picture(&mut cand) {
                log::info(
                    "Capture: monitor WGC delivers only black frames (exclusive fullscreen); falling back to WGC window capture of the game window.",
                );
                let mut old = std::mem::replace(capturer, cand);
                old.close();
                true
            } else {
                cand.close();
                log::warn(
                    "Capture: window fallback also delivers only black frames; staying with monitor WGC.",
                );
                false
            }
        }
        Err(e) => {
            log::warn(&format!(
                "Capture: window fallback could not start: {e:#}"
            ));
            false
        }
    }
}

/// Rueckwechsel auf Monitor-WGC, wenn dieser wieder ein echtes Bild liefert.
pub(super) fn try_monitor_restore(
    capturer: &mut Capturer,
    include_cursor: bool,
    monitor: i32,
    out_w: u32,
    out_h: u32,
) -> bool {
    let aspect = capturer.aspect;
    match Capturer::new(include_cursor, monitor).and_then(|mut c| {
        c.aspect = aspect;
        c.configure_output(out_w, out_h)?;
        Ok(c)
    }) {
        Ok(mut cand) => {
            if capturer_has_picture(&mut cand) {
                log::info(
                    "Capture: monitor WGC delivers a picture again; window fallback stopped.",
                );
                let mut old = std::mem::replace(capturer, cand);
                old.close();
                true
            } else {
                cand.close();
                false
            }
        }
        Err(e) => {
            log::warn(&format!(
                "Capture: switch back to monitor WGC failed: {e:#}"
            ));
            false
        }
    }
}

/// Zustand der Schwarz-Erkennung und des Fenster-Fallbacks.
pub(super) struct Fallback {
    window_fallback: bool,
    next_fallback_try: i64,
    next_monitor_probe: i64,
    black_since: Option<i64>,
    black_logged: bool,
    black_frames: u64,
}

pub(super) enum Switch {
    None,
    ToWindow,
}

impl Fallback {
    pub(super) fn new() -> Self {
        Self {
            window_fallback: false,
            next_fallback_try: 0,
            next_monitor_probe: 0,
            black_since: None,
            black_logged: false,
            black_frames: 0,
        }
    }

    pub(super) fn black_frames(&self) -> u64 {
        self.black_frames
    }

    /// Im Fenster-Fallback pruefen, ob Monitor-WGC wieder Bild liefert (alle 10 s).
    pub(super) fn maybe_restore(
        &mut self,
        now: i64,
        capturer: &mut Capturer,
        cursor: bool,
        monitor: i32,
        out_w: u32,
        out_h: u32,
    ) -> bool {
        if !self.window_fallback || now < self.next_monitor_probe {
            return false;
        }
        self.next_monitor_probe = now + 10 * 10_000_000;
        if try_monitor_restore(capturer, cursor, monitor, out_w, out_h) {
            self.window_fallback = false;
            self.black_since = None;
            self.black_logged = false;
            true
        } else {
            false
        }
    }

    /// Frischen Frame auswerten: schwarze Frames zaehlen/loggen und ggf. auf
    /// die WGC-Fensteraufnahme des Spiel-Fensters umschalten.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_frame(
        &mut self,
        is_fresh: bool,
        is_black: bool,
        pts: i64,
        capturer: &mut Capturer,
        cursor: bool,
        out_w: u32,
        out_h: u32,
    ) -> Switch {
        if !is_fresh {
            return Switch::None;
        }
        let label = capturer.label.clone();
        if is_black {
            self.black_frames += 1;
            let since = *self.black_since.get_or_insert(pts);
            let secs = (pts - since) as f64 / 10_000_000.0;
            if !self.black_logged && secs >= 2.0 {
                self.black_logged = true;
                log::warn(&format!(
                    "Capture: WARNING frames are black/empty for {:.1} s ({}; exclusive fullscreen scene?)",
                    secs, label
                ));
            }
            // Laenger schwarz: auf WGC-Fensteraufnahme des Spiel-Fensters
            // umschalten (exklusiver Fullscreen). Nur ein Versuch alle 5 s.
            if !self.window_fallback && secs >= 3.0 && pts >= self.next_fallback_try {
                self.next_fallback_try = pts + 5 * 10_000_000;
                if try_window_fallback(capturer, cursor, out_w, out_h) {
                    self.window_fallback = true;
                    self.next_monitor_probe = pts + 10 * 10_000_000;
                    self.black_since = None;
                    self.black_logged = false;
                    return Switch::ToWindow;
                }
            }
        } else if let Some(since) = self.black_since.take() {
            let secs = (pts - since) as f64 / 10_000_000.0;
            log::info(&format!(
                "Capture: picture content again after {:.1} s of black frames ({}).",
                secs, label
            ));
            self.black_logged = false;
        }
        Switch::None
    }
}
