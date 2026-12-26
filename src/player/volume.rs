//! Playback volume state, gain scaling and slider geometry helpers.
//!
//! Pure Rust without Windows imports so the unit tests run on any platform.

/// Step of one mouse wheel notch over the volume bar.
pub const WHEEL_STEP: f32 = 0.05;

/// Volume below this level shows the "low" speaker icon.
#[allow(dead_code)]
pub const LOW_ICON_BELOW: f32 = 0.5;

/// Icon state of the player mute button.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeIconState {
    Mute,
    Low,
    Loud,
}

/// Volume of the in-app player: slider level, soft mute and the level to
/// restore when mute is clicked again.
///
/// `level` is the audible slider value (0..=1). When `muted` is true the
/// output is silent while `level` keeps the last audible value, so the next
/// mute click restores it. Dragging to 0 keeps `saved` so a mute click at 0
/// brings the last audible level back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeState {
    level: f32,
    muted: bool,
    saved: f32,
}

impl Default for VolumeState {
    fn default() -> Self {
        Self {
            level: 1.0,
            muted: false,
            saved: 1.0,
        }
    }
}

impl VolumeState {
    /// Initial state for a player that opens muted (compatibility path).
    pub fn from_muted(muted: bool) -> Self {
        let mut s = Self::default();
        if muted {
            s.toggle_mute();
        }
        s
    }

    /// Sets the slider level (0..=1). A value above 0 unmutes and becomes the
    /// level restored by the next mute click; 0 is silent and keeps the
    /// previously saved level. Returns true when the state changed.
    pub fn set_level(&mut self, level: f32) -> bool {
        let v = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let before = (self.level.to_bits(), self.muted);
        if v > 0.0 {
            self.level = v;
            self.saved = v;
            self.muted = false;
        } else {
            self.level = 0.0;
            self.muted = false;
        }
        before != (self.level.to_bits(), self.muted)
    }

    /// Mute click: silent with the old level remembered; a second click
    /// restores the old level. At level 0 it restores the last audible level.
    pub fn toggle_mute(&mut self) {
        if self.muted {
            self.muted = false;
        } else if self.level > 0.0 {
            self.saved = self.level;
            self.muted = true;
        } else {
            self.level = if self.saved > 0.0 { self.saved } else { 1.0 };
            self.muted = false;
        }
    }

    /// Mouse wheel over the bar: adds `delta` to the shown level.
    #[allow(dead_code)]
    pub fn nudge(&mut self, delta: f32) -> bool {
        let base = self.shown_level();
        self.set_level(base + delta)
    }

    /// Layers of the current output gain (0.0 when muted or at 0).
    pub fn gain(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.level.clamp(0.0, 1.0)
        }
    }

    /// Slider position shown to the user (0 while muted).
    pub fn shown_level(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.level.clamp(0.0, 1.0)
        }
    }

    /// True when the output is silent (muted or dragged to 0).
    pub fn is_muted(&self) -> bool {
        self.gain() <= 0.0
    }

    /// Honest icon for the current state.
    #[allow(dead_code)]
    pub fn icon(&self) -> VolumeIconState {
        let g = self.gain();
        if g <= 0.0 {
            VolumeIconState::Mute
        } else if g < LOW_ICON_BELOW {
            VolumeIconState::Low
        } else {
            VolumeIconState::Loud
        }
    }
}

/// Slider level 0..1 from a mouse y position (top = 100 %, bottom = 0 %).
pub fn level_from_y(y: f32, top: f32, bottom: f32) -> f32 {
    if bottom <= top {
        return 0.0;
    }
    ((bottom - y) / (bottom - top)).clamp(0.0, 1.0)
}

/// Knob y position for a slider level 0..1 (top = 100 %, bottom = 0 %).
pub fn y_from_level(level: f32, top: f32, bottom: f32) -> f32 {
    bottom - level.clamp(0.0, 1.0) * (bottom - top)
}

/// Applies `gain` (0..=1) to one 16-bit sample.
#[allow(dead_code)]
pub fn sample_gain(sample: i16, gain: f32) -> i16 {
    let g = if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if (g - 1.0).abs() < 1e-6 {
        return sample;
    }
    (sample as f32 * g).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

/// Copies 16-bit little-endian PCM from `src` to `dst` with `gain` applied.
/// `dst` must be at least as long as `src`; extra bytes in `dst` stay unused.
pub fn scale_pcm_i16(src: &[u8], dst: &mut [u8], gain: f32) {
    let g = if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let n = src.len().min(dst.len());
    if (g - 1.0).abs() < 1e-6 {
        dst[..n].copy_from_slice(&src[..n]);
        return;
    }
    if g <= 0.0 {
        dst[..n].fill(0);
        return;
    }
    let mut i = 0;
    while i + 1 < n {
        let s = i16::from_le_bytes([src[i], src[i + 1]]);
        let v = (s as f32 * g).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        let b = v.to_le_bytes();
        dst[i] = b[0];
        dst[i + 1] = b[1];
        i += 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_full_and_loud() {
        let v = VolumeState::default();
        assert_eq!(v.gain(), 1.0);
        assert_eq!(v.shown_level(), 1.0);
        assert!(!v.is_muted());
        assert_eq!(v.icon(), VolumeIconState::Loud);
    }

    #[test]
    fn set_level_clamps_and_reports_changes() {
        let mut v = VolumeState::default();
        assert!(v.set_level(0.5));
        assert_eq!(v.gain(), 0.5);
        assert_eq!(v.shown_level(), 0.5);
        assert_eq!(v.icon(), VolumeIconState::Loud);
        assert!(!v.set_level(0.5));
        assert!(v.set_level(2.0));
        assert_eq!(v.gain(), 1.0);
        assert!(v.set_level(-1.0));
        assert_eq!(v.gain(), 0.0);
        assert!(v.is_muted());
        assert_eq!(v.icon(), VolumeIconState::Mute);
        // Non-finite input is treated as silence, never as NaN gain.
        assert!(v.set_level(0.3));
        assert!(v.set_level(f32::NAN));
        assert_eq!(v.gain(), 0.0);
    }

    #[test]
    fn low_level_shows_low_icon() {
        let mut v = VolumeState::default();
        v.set_level(0.3);
        assert_eq!(v.icon(), VolumeIconState::Low);
        assert_eq!(v.shown_level(), 0.3);
    }

    #[test]
    fn mute_click_remembers_and_restores_level() {
        let mut v = VolumeState::default();
        v.set_level(0.7);
        v.toggle_mute();
        assert_eq!(v.gain(), 0.0);
        assert_eq!(v.shown_level(), 0.0);
        assert!(v.is_muted());
        assert_eq!(v.icon(), VolumeIconState::Mute);
        // Second click returns to the old level.
        v.toggle_mute();
        assert_eq!(v.gain(), 0.7);
        assert_eq!(v.shown_level(), 0.7);
        assert!(!v.is_muted());
        assert_eq!(v.icon(), VolumeIconState::Loud);
    }

    #[test]
    fn drag_to_zero_is_silent_and_drag_up_is_audible() {
        let mut v = VolumeState::default();
        v.set_level(0.6);
        v.set_level(0.0);
        assert_eq!(v.gain(), 0.0);
        assert!(v.is_muted());
        assert_eq!(v.icon(), VolumeIconState::Mute);
        v.set_level(0.2);
        assert_eq!(v.gain(), 0.2);
        assert!(!v.is_muted());
        assert_eq!(v.icon(), VolumeIconState::Low);
    }

    #[test]
    fn drag_unmutes_when_muted() {
        let mut v = VolumeState::default();
        v.set_level(0.8);
        v.toggle_mute();
        v.set_level(0.4);
        assert_eq!(v.gain(), 0.4);
        assert!(!v.is_muted());
    }

    #[test]
    fn mute_click_at_zero_restores_last_audible_level() {
        let mut v = VolumeState::default();
        v.set_level(0.65);
        v.set_level(0.0);
        v.toggle_mute();
        assert_eq!(v.gain(), 0.65);
        assert!(!v.is_muted());
    }

    #[test]
    fn wheel_nudges_from_shown_level() {
        let mut v = VolumeState::default();
        v.nudge(-WHEEL_STEP);
        assert!((v.gain() - 0.95).abs() < 1e-6);
        v.set_level(0.02);
        v.toggle_mute();
        assert_eq!(v.shown_level(), 0.0);
        v.nudge(WHEEL_STEP);
        assert!((v.gain() - WHEEL_STEP).abs() < 1e-6);
    }

    #[test]
    fn mouse_y_maps_to_level() {
        let (top, bottom) = (100.0_f32, 220.0_f32);
        assert_eq!(level_from_y(100.0, top, bottom), 1.0);
        assert_eq!(level_from_y(220.0, top, bottom), 0.0);
        assert!((level_from_y(160.0, top, bottom) - 0.5).abs() < 1e-6);
        assert_eq!(level_from_y(0.0, top, bottom), 1.0);
        assert_eq!(level_from_y(999.0, top, bottom), 0.0);
        assert_eq!(level_from_y(150.0, 200.0, 100.0), 0.0);
    }

    #[test]
    fn level_roundtrips_through_knob_y() {
        let (top, bottom) = (80.0_f32, 200.0_f32);
        for lvl in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
            let y = y_from_level(lvl, top, bottom);
            assert!((level_from_y(y, top, bottom) - lvl).abs() < 1e-5);
        }
        assert_eq!(y_from_level(0.0, top, bottom), bottom);
        assert_eq!(y_from_level(1.0, top, bottom), top);
    }

    #[test]
    fn sample_gain_scales_and_clamps() {
        assert_eq!(sample_gain(1000, 1.0), 1000);
        assert_eq!(sample_gain(1000, 0.5), 500);
        assert_eq!(sample_gain(-1000, 0.5), -500);
        assert_eq!(sample_gain(1000, 0.0), 0);
        assert_eq!(sample_gain(i16::MIN, 1.0), i16::MIN);
        assert_eq!(sample_gain(i16::MIN, 0.5), i16::MIN / 2);
        assert_eq!(sample_gain(1000, f32::NAN), 0);
    }

    #[test]
    fn pcm_scaling_copies_at_full_volume() {
        let src: Vec<u8> = [1000i16, -2000, 32767, -32768]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mut dst = vec![0xffu8; src.len() + 4];
        scale_pcm_i16(&src, &mut dst, 1.0);
        assert_eq!(&dst[..src.len()], &src[..]);
        assert_eq!(&dst[src.len()..], &[0xff; 4]);
    }

    #[test]
    fn pcm_scaling_halves_and_silences() {
        let src: Vec<u8> = [1000i16, -2000, 32767, -32768]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mut half = vec![0u8; src.len()];
        scale_pcm_i16(&src, &mut half, 0.5);
        let out: Vec<i16> = half
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(out, vec![500, -1000, 16384, -16384]);
        let mut zero = vec![0x7fu8; src.len()];
        scale_pcm_i16(&src, &mut zero, 0.0);
        assert!(zero.iter().all(|b| *b == 0));
    }
}
