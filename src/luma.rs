//! Schwarz-Erkennung für NV12-Frames (nur Y-Ebene).
//!
//! Samplet gleichmäßig über die ganze Fläche (16×9-Raster mit 3×3-Blöcken)
//! plus horizontale und vertikale Mittelstreifen. Ein Frame gilt nur dann als
//! Inhalt, wenn ein relevanter Anteil der Bildfläche Helligkeit über der
//! Schwelle hat. Ein kleiner heller Cursor (wenige Pixel) erreicht diesen
//! Anteil nicht. Kein Zustand, keine Windows-Abhängigkeit (testbar auf jeder
//! Plattform).

pub const LUMA_THRESHOLD: u8 = 20;
/// At least this share of samples must be bright to count as picture content.
pub const MIN_BRIGHT_PERCENT: usize = 8;

/// True when the Y plane (width × height, tightly packed) has picture content.
pub fn y_has_content(y: &[u8], width: usize, height: usize) -> bool {
    if width < 2 || height < 2 || y.len() < width * height {
        return false;
    }
    let mut total = 0usize;
    let mut bright = 0usize;
    let mut sample = |x: usize, yy: usize| {
        total += 1;
        if y[yy * width + x] > LUMA_THRESHOLD {
            bright += 1;
        }
    };
    // 16 columns × 9 rows evenly across the whole frame; each grid point uses
    // a 3×3 block so single noisy pixels do not count.
    const COLS: usize = 16;
    const ROWS: usize = 9;
    for gy in 0..ROWS {
        let cy = ((2 * gy + 1) * height / (2 * ROWS)).min(height - 1);
        for gx in 0..COLS {
            let cx = ((2 * gx + 1) * width / (2 * COLS)).min(width - 1);
            for dy in -1i32..=1 {
                let sy = (cy as i32 + dy).clamp(0, height as i32 - 1) as usize;
                for dx in -1i32..=1 {
                    let sx = (cx as i32 + dx).clamp(0, width as i32 - 1) as usize;
                    sample(sx, sy);
                }
            }
        }
    }
    // Center strips: one horizontal and one vertical line through the middle.
    let mid_y = height / 2;
    for i in 0..32 {
        let x = ((2 * i + 1) * width / 64).min(width - 1);
        sample(x, mid_y);
    }
    let mid_x = width / 2;
    for i in 0..16 {
        let yy = ((2 * i + 1) * height / 32).min(height - 1);
        sample(mid_x, yy);
    }
    total > 0 && bright * 100 >= total * MIN_BRIGHT_PERCENT
}

/// Convenience wrapper: true when the frame is black/empty.
pub fn y_is_black(y: &[u8], width: usize, height: usize) -> bool {
    !y_has_content(y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(width: usize, height: usize, luma: u8) -> Vec<u8> {
        vec![luma; width * height]
    }

    #[test]
    fn black_frame_with_bright_cursor_is_black() {
        let (w, h) = (320usize, 180usize);
        let mut y = fill(w, h, 16);
        // 32×32 white cursor block at the top left region.
        for yy in 20..52 {
            for x in 20..52 {
                y[yy * w + x] = 235;
            }
        }
        assert!(y_is_black(&y, w, h));
    }

    #[test]
    fn full_picture_is_content() {
        let (w, h) = (320usize, 180usize);
        let y = fill(w, h, 120);
        assert!(y_has_content(&y, w, h));
        // Dark but visible scene (16 = black, 40 = dark gray).
        let y = fill(w, h, 40);
        assert!(y_has_content(&y, w, h));
    }

    #[test]
    fn half_picture_is_content() {
        let (w, h) = (320usize, 180usize);
        let mut y = fill(w, h, 16);
        for yy in 0..h / 2 {
            for x in 0..w {
                y[yy * w + x] = 150;
            }
        }
        assert!(y_has_content(&y, w, h));
    }

    #[test]
    fn tiny_spots_are_not_content() {
        let (w, h) = (640usize, 360usize);
        let mut y = fill(w, h, 16);
        // A few isolated bright pixels, e.g. cursor at the mouse edge.
        for x in 100..110 {
            y[100 * w + x] = 255;
        }
        for yy in 200..205 {
            y[yy * w + 400] = 255;
        }
        assert!(y_is_black(&y, w, h));
    }

    #[test]
    fn degenerate_sizes_are_black() {
        assert!(y_is_black(&[], 0, 0));
        assert!(y_is_black(&[16; 4], 2, 2));
        assert!(y_is_black(&[16; 4], 10, 10));
    }
}
