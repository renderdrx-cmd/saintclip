//! Reine Logik fuer Aufloesungs-/FPS-Stufen, Encoder-Fallback und RAM-Schaetzung.
//! Keine Windows-Abhaengigkeiten, damit die Logik testbar bleibt.

/// FPS-Auswahl in der UI (aufsteigend).
pub const FPS_PRESETS: [u32; 4] = [30, 60, 120, 144];

/// Ab dieser geschaetzten RAM-Groesse wird gewarnt (~1 GB).
pub const RAM_WARN_MB: u32 = 1024;

/// Standard-Aufloesungsstufen (Hoehen), absteigend fuer den Fallback.
const RESOLUTION_STEPS: [u32; 6] = [2160, 1440, 1080, 720, 480, 360];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LadderStep {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferEstimate {
    pub ring_mb: u32,
    pub ram_mb: u32,
    pub over_limit: bool,
}

fn even(v: u32) -> u32 {
    (v & !1).max(2)
}

fn scaled_width(req_w: u32, req_h: u32, height: u32) -> u32 {
    let req_w = req_w.max(2) as u64;
    let req_h = req_h.max(2) as u64;
    let raw = (req_w * height as u64 + req_h / 2) / req_h;
    let even_w = ((raw + 1) / 2) * 2;
    even(even_w.min(u32::MAX as u64) as u32)
}

/// Alle Stufen in Fallback-Reihenfolge: zuerst die Bildrate senken, dann die
/// Aufloesung. Die erste Stufe ist immer die angeforderte Kombination.
pub fn fallback_ladder(req_w: u32, req_h: u32, req_fps: u32) -> Vec<LadderStep> {
    let req_w = even(req_w);
    let req_h = even(req_h);
    let req_fps = req_fps.max(1);
    let mut fps_steps = vec![req_fps];
    for f in FPS_PRESETS.iter().rev() {
        if *f < req_fps {
            fps_steps.push(*f);
        }
    }
    let mut res_steps = vec![req_h];
    for h in RESOLUTION_STEPS.iter() {
        if *h < req_h {
            res_steps.push(even(*h));
        }
    }
    let mut out = Vec::with_capacity(res_steps.len() * fps_steps.len());
    for h in res_steps {
        let w = scaled_width(req_w, req_h, h);
        for fps in &fps_steps {
            out.push(LadderStep {
                width: w,
                height: h,
                fps: *fps,
            });
        }
    }
    out
}

/// Anzeigename einer Aufloesungshoehe, z. B. 1080 -> "1080p", 2160 -> "4K".
pub fn resolution_name(height: u32) -> String {
    match height {
        2160 => "4K".to_string(),
        1440 => "1440p".to_string(),
        1080 => "1080p".to_string(),
        720 => "720p".to_string(),
        h => format!("{h}p"),
    }
}

/// Klarer englischer Hinweis, wenn der Encoder nicht die gewuenschte Stufe kann.
/// `None`, wenn angeforderte und gewaehlte Stufe gleich sind.
pub fn fallback_notice(
    requested: LadderStep,
    chosen: LadderStep,
) -> Option<String> {
    if requested.width == chosen.width
        && requested.height == chosen.height
        && requested.fps == chosen.fps
    {
        return None;
    }
    Some(format!(
        "Encoder supports up to {} at {} fps on this PC (requested {} at {} fps).",
        resolution_name(chosen.height),
        chosen.fps,
        resolution_name(requested.height),
        requested.fps
    ))
}

/// Estimated RAM use of the actually allocated ring arena plus working buffers
/// (capture and encoder frames in flight) from the target size and FPS.
/// Conservative and rounded up.
pub fn estimate_ring_ram(arena_bytes: usize, width: u32, height: u32, fps: u32) -> BufferEstimate {
    let width = width.max(2);
    let height = height.max(2);
    let fps = fps.max(1);
    let frame_mb = (width as f64 * height as f64 * 1.5) / (1024.0 * 1024.0);
    // Ring arena + system buffers of the capture/encoder queues. More FPS
    // means more frames in flight and therefore more working RAM.
    let queued_frames = 6.0 + ((fps as f64) / 30.0).ceil();
    let working_mb = (32.0 + frame_mb * queued_frames).ceil() as u32;
    let arena_mb = (arena_bytes as f64 / (1024.0 * 1024.0)).ceil() as u32;
    let ram_mb = arena_mb.saturating_add(working_mb);
    BufferEstimate {
        ring_mb: arena_mb,
        ram_mb,
        over_limit: ram_mb > RAM_WARN_MB,
    }
}

/// Settings status line: the allocated arena (same source as the "Memory:"
/// log line) and the estimated total RAM use.
pub fn buffer_status_text(est: BufferEstimate, arena_bytes: usize) -> String {
    format!(
        "Ring buffer: {:.1} MB allocated (about {} MB RAM)",
        arena_bytes as f64 / (1024.0 * 1024.0),
        est.ram_mb
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(w: u32, h: u32, fps: u32) -> LadderStep {
        LadderStep {
            width: w,
            height: h,
            fps,
        }
    }

    #[test]
    fn ladder_drops_fps_before_resolution() {
        let ladder = fallback_ladder(3840, 2160, 144);
        let first_six: Vec<(u32, u32, u32)> = ladder
            .iter()
            .take(6)
            .map(|s| (s.width, s.height, s.fps))
            .collect();
        assert_eq!(
            first_six,
            vec![
                (3840, 2160, 144),
                (3840, 2160, 120),
                (3840, 2160, 60),
                (3840, 2160, 30),
                (2560, 1440, 144),
                (2560, 1440, 120),
            ]
        );
        assert_eq!(ladder[0], step(3840, 2160, 144));
        let middle = ladder.iter().find(|s| s.height == 1080 && s.fps == 60).unwrap();
        assert_eq!(*middle, step(1920, 1080, 60));
    }

    #[test]
    fn ladder_contains_exact_request_and_keeps_aspect() {
        let ladder = fallback_ladder(1920, 1080, 60);
        assert_eq!(
            ladder,
            vec![
                step(1920, 1080, 60),
                step(1920, 1080, 30),
                step(1280, 720, 60),
                step(1280, 720, 30),
                step(854, 480, 60),
                step(854, 480, 30),
                step(640, 360, 60),
                step(640, 360, 30),
            ]
        );
        let ultra = fallback_ladder(3440, 1440, 30);
        assert_eq!(ultra[0], step(3440, 1440, 30));
        let h1080 = ultra.iter().find(|s| s.height == 1080).unwrap();
        assert_eq!(h1080.width, 2580);
    }

    #[test]
    fn notice_names_encoder_max_and_request() {
        let note = fallback_notice(step(3840, 2160, 144), step(1920, 1080, 60)).unwrap();
        assert_eq!(
            note,
            "Encoder supports up to 1080p at 60 fps on this PC (requested 4K at 144 fps)."
        );
        assert!(fallback_notice(step(1920, 1080, 60), step(1920, 1080, 60)).is_none());
        let only_fps = fallback_notice(step(2560, 1440, 144), step(2560, 1440, 60)).unwrap();
        assert!(only_fps.starts_with("Encoder supports up to 1440p at 60 fps on this PC"));
    }

    #[test]
    fn buffer_estimate_grows_with_resolution_fps_and_warns_over_1gb() {
        let mb = 1024 * 1024;
        let arena = 85_100_000usize;
        let hd = estimate_ring_ram(arena, 1920, 1080, 60);
        let uhd = estimate_ring_ram(arena, 3840, 2160, 144);
        assert_eq!(hd.ring_mb, 82);
        assert!(hd.ram_mb > hd.ring_mb);
        assert!(!hd.over_limit);
        assert!(uhd.ram_mb > hd.ram_mb + 100);
        assert!(!uhd.over_limit);
        assert_eq!(
            buffer_status_text(hd, arena),
            format!(
                "Ring buffer: 81.2 MB allocated (about {} MB RAM)",
                hd.ram_mb
            )
        );
        let big = estimate_ring_ram(1024 * mb, 3840, 2160, 144);
        assert!(big.over_limit);
        assert!(big.ram_mb > RAM_WARN_MB);
        let hd_big = estimate_ring_ram(1024 * mb, 1920, 1080, 30);
        assert!(hd_big.over_limit);
    }
}
