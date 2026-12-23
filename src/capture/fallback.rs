//! Fallback bei schwarzen Frames (exklusiver Fullscreen): WGC-Fensteraufnahme
//! des groessten passenden Spiel-Fensters und Rueckwechsel auf Monitor-WGC.

use super::helpers::capturer_has_picture;
use super::prelude::*;
use super::Capturer;

/// Sucht bis zu 3 Mal ueber etwa 2 s nach einem passenden Spiel-Fenster
/// (mindestens 60 % Monitorflaeche) und liefert eine Fensteraufnahme, sobald
/// zwei aufeinanderfolgende Frames echtes Bild zeigen.
fn find_picture_window(
    include_cursor: bool,
    aspect: Option<(u32, u32)>,
    out_w: u32,
    out_h: u32,
    mem: Arc<crate::mem::MemCounters>,
) -> Option<Capturer> {
    for attempt in 0..3 {
        if let Some(hwnd) = crate::game::capture_window_for_foreground_process() {
            let created = Capturer::new_window(include_cursor, hwnd, mem.clone()).and_then(|mut c| {
                c.aspect = aspect;
                c.configure_output(out_w, out_h)?;
                Ok(c)
            });
            if let Ok(mut cand) = created {
                if capturer_has_picture(&mut cand) {
                    return Some(cand);
                }
                cand.close();
            }
        }
        if attempt < 2 {
            thread::sleep(Duration::from_millis(400));
        }
    }
    None
}

/// Umschalten auf WGC-Fensteraufnahme des Spiel-Fensters, wenn dieses ein
/// echtes Bild liefert. Liefert true, wenn umgeschaltet wurde.
pub(super) fn try_window_fallback(
    capturer: &mut Capturer,
    include_cursor: bool,
    out_w: u32,
    out_h: u32,
) -> bool {
    let aspect = capturer.aspect;
    let mem = capturer.mem.clone();
    if let Some(cand) = find_picture_window(include_cursor, aspect, out_w, out_h, mem) {
        log::info(
            "Capture: monitor WGC delivers only black frames (exclusive fullscreen); falling back to WGC window capture of the game window.",
        );
        let mut old = std::mem::replace(capturer, cand);
        old.close();
        capturer.publish_mem();
        true
    } else {
        log::warn(
            "Capture: window fallback also delivers only black frames; staying with monitor WGC.",
        );
        false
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
    let mem = capturer.mem.clone();
    match Capturer::new(include_cursor, monitor, mem).and_then(|mut c| {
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
                capturer.publish_mem();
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
    /// Previous fresh frame had picture content (two in a row are needed).
    prev_fresh_content: bool,
    /// Start of black frames while in window fallback (for re-search).
    window_black_since: Option<i64>,
    next_window_retry: i64,
    /// Start of missing frames in window fallback (recreated/invalid window).
    no_frame_since: Option<i64>,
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
            prev_fresh_content: false,
            window_black_since: None,
            next_window_retry: 0,
            no_frame_since: None,
        }
    }

    pub(super) fn note_frames(&mut self) {
        self.no_frame_since = None;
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
            self.prev_fresh_content = false;
            self.window_black_since = None;
            self.no_frame_since = None;
            true
        } else {
            false
        }
    }

    /// Window fallback delivers no frames at all (game recreated its window or
    /// the handle became invalid): search for a suitable game window again.
    pub(super) fn maybe_reacquire_no_frames(
        &mut self,
        now: i64,
        capturer: &mut Capturer,
        cursor: bool,
        out_w: u32,
        out_h: u32,
    ) -> bool {
        if !self.window_fallback {
            self.no_frame_since = None;
            return false;
        }
        let since = *self.no_frame_since.get_or_insert(now);
        if now - since >= 800_000 && now >= self.next_window_retry {
            self.next_window_retry = now + 2 * 10_000_000;
            if let Some(cand) = find_picture_window(cursor, capturer.aspect, out_w, out_h, capturer.mem.clone()) {
                log::info("Capture: game window changed; window capture restarted.");
                let mut old = std::mem::replace(capturer, cand);
                old.close();
                capturer.publish_mem();
                self.no_frame_since = None;
                self.window_black_since = None;
                self.black_since = None;
                self.black_logged = false;
                self.prev_fresh_content = false;
                return true;
            }
        }
        false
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
        let content = !is_black;
        // A single non-black frame (e.g. only a bright cursor) is not enough
        // to call it picture content: two consecutive fresh frames must show
        // content, and the black detection already ignores cursor-sized areas.
        let confirmed_content = content && self.prev_fresh_content;
        self.prev_fresh_content = content;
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
            if self.window_fallback {
                self.no_frame_since = None;
                // The game may have recreated its window (new handle/size).
                // Search again instead of giving up while frames stay black.
                let wsince = *self.window_black_since.get_or_insert(pts);
                if pts - wsince >= 10_000_000 && pts >= self.next_window_retry {
                    self.next_window_retry = pts + 2 * 10_000_000;
                    if let Some(cand) =
                        find_picture_window(cursor, capturer.aspect, out_w, out_h, capturer.mem.clone())
                    {
                        log::info(
                            "Capture: game window changed; window capture restarted.",
                        );
                        let mut old = std::mem::replace(capturer, cand);
                        old.close();
                        capturer.publish_mem();
                        self.window_black_since = None;
                        self.black_since = None;
                        self.black_logged = false;
                        self.prev_fresh_content = false;
                        return Switch::ToWindow;
                    }
                }
                return Switch::None;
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
                    self.prev_fresh_content = false;
                    self.window_black_since = None;
                    return Switch::ToWindow;
                }
            }
        } else {
            if self.window_fallback {
                if confirmed_content {
                    self.window_black_since = None;
                }
            } else if confirmed_content {
                if let Some(since) = self.black_since.take() {
                    let secs = (pts - since) as f64 / 10_000_000.0;
                    log::info(&format!(
                        "Capture: picture content again after {:.1} s of black frames ({}).",
                        secs, label
                    ));
                    self.black_logged = false;
                }
            }
        }
        Switch::None
    }
}
