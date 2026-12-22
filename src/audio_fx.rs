//! Pure audio helpers for the recording extras: mono mix, push-to-talk gate
//! and microphone noise filter. No Windows dependencies so the behaviour can
//! be unit tested on any platform.

use std::sync::atomic::{AtomicBool, Ordering};

/// Global state written by the low-level push-to-talk hook and read by the
/// audio mixer. False when no hook is active, so the microphone stays muted.
static PTT_HELD: AtomicBool = AtomicBool::new(false);

/// Sets whether the push-to-talk key is currently held.
pub fn set_ptt_held(held: bool) {
    PTT_HELD.store(held, Ordering::Relaxed);
}

/// Returns whether the push-to-talk key is currently held.
pub fn ptt_held() -> bool {
    PTT_HELD.load(Ordering::Relaxed)
}

/// Mixes one frame. Stereo keeps both channels; mono sums PC sound and
/// microphone to one centered value (average of each stereo source).
pub fn mix_sample(
    system: [f32; 2],
    mic: [f32; 2],
    system_vol: f32,
    mic_vol: f32,
    mono: bool,
) -> [f32; 2] {
    if mono {
        let v = (system[0] + system[1]) * 0.5 * system_vol
            + (mic[0] + mic[1]) * 0.5 * mic_vol;
        [v, v]
    } else {
        [
            system[0] * system_vol + mic[0] * mic_vol,
            system[1] * system_vol + mic[1] * mic_vol,
        ]
    }
}

/// Builds one stereo frame pair for a single separated audio track (game or
/// microphone). Mono averages the stereo source to the center; stereo keeps
/// both channels. `volume` scales the whole frame.
pub fn track_sample(source: [f32; 2], volume: f32, mono: bool) -> [f32; 2] {
    if mono {
        let v = (source[0] + source[1]) * 0.5 * volume;
        [v, v]
    } else {
        [source[0] * volume, source[1] * volume]
    }
}

/// Smooth push-to-talk gain: ramps to 1 while the key is held and back to 0
/// after release. The ramp avoids clicks at the edges of a spoken word.
pub struct PttGate {
    gain: f32,
    attack_step: f32,
    release_step: f32,
}

pub const PTT_ATTACK_MS: f32 = 8.0;
pub const PTT_RELEASE_MS: f32 = 25.0;

impl PttGate {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            gain: 0.0,
            attack_step: 1.0 / (PTT_ATTACK_MS / 1000.0 * rate).max(1.0),
            release_step: 1.0 / (PTT_RELEASE_MS / 1000.0 * rate).max(1.0),
        }
    }

    /// Advances the gate by one sample and returns the current gain (0..=1).
    pub fn process(&mut self, held: bool) -> f32 {
        if held {
            self.gain = (self.gain + self.attack_step).min(1.0);
        } else {
            self.gain = (self.gain - self.release_step).max(0.0);
        }
        self.gain
    }

    #[cfg(test)]
    pub fn gain(&self) -> f32 {
        self.gain
    }
}

/// Soft microphone cleanup: a first-order high-pass removes low rumble and a
/// soft gate with hysteresis attenuates background noise. Attack and release
/// are deliberately smooth so speech starts and ends are not chopped.
pub struct NoiseFilter {
    hp_a: f32,
    hp_x: [f32; 2],
    hp_y: [f32; 2],
    env: f32,
    env_attack: f32,
    env_release: f32,
    open_threshold: f32,
    close_threshold: f32,
    gate: f32,
    gate_attack: f32,
    gate_release: f32,
    open: bool,
}

pub const NOISE_HP_HZ: f32 = 90.0;
pub const NOISE_OPEN_DB: f32 = -44.0;
pub const NOISE_CLOSE_DB: f32 = -52.0;
pub const NOISE_ENV_ATTACK_MS: f32 = 2.0;
pub const NOISE_ENV_RELEASE_MS: f32 = 120.0;
pub const NOISE_GATE_ATTACK_MS: f32 = 15.0;
pub const NOISE_GATE_RELEASE_MS: f32 = 180.0;

impl NoiseFilter {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        let rc = 1.0 / (2.0 * std::f32::consts::PI * NOISE_HP_HZ);
        let dt = 1.0 / rate;
        let hp_a = rc / (rc + dt);
        let db = |v: f32| 10f32.powf(v / 20.0);
        let coeff = |ms: f32| 1.0 - (-dt / (ms / 1000.0)).exp();
        Self {
            hp_a,
            hp_x: [0.0; 2],
            hp_y: [0.0; 2],
            env: 0.0,
            env_attack: coeff(NOISE_ENV_ATTACK_MS),
            env_release: coeff(NOISE_ENV_RELEASE_MS),
            open_threshold: db(NOISE_OPEN_DB),
            close_threshold: db(NOISE_CLOSE_DB),
            gate: 0.0,
            gate_attack: coeff(NOISE_GATE_ATTACK_MS),
            gate_release: coeff(NOISE_GATE_RELEASE_MS),
            open: false,
        }
    }

    /// Filters one stereo frame and returns the cleaned stereo frame.
    pub fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let mut hp = [0.0f32; 2];
        for ch in 0..2 {
            let y = self.hp_a * (self.hp_y[ch] + input[ch] - self.hp_x[ch]);
            self.hp_x[ch] = input[ch];
            self.hp_y[ch] = y;
            hp[ch] = y;
        }
        let peak = hp[0].abs().max(hp[1].abs());
        let env_coeff = if peak > self.env {
            self.env_attack
        } else {
            self.env_release
        };
        self.env += (peak - self.env) * env_coeff;
        if self.env >= self.open_threshold {
            self.open = true;
        } else if self.env <= self.close_threshold {
            self.open = false;
        }
        let target = if self.open { 1.0 } else { 0.0 };
        let gate_coeff = if target > self.gate {
            self.gate_attack
        } else {
            self.gate_release
        };
        self.gate += (target - self.gate) * gate_coeff;
        [hp[0] * self.gate, hp[1] * self.gate]
    }

    #[cfg(test)]
    pub fn gate(&self) -> f32 {
        self.gate
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_frame(phase: &mut f32, amp: f32, rate: f32, hz: f32) -> [f32; 2] {
        *phase += 2.0 * std::f32::consts::PI * hz / rate;
        if *phase > 2.0 * std::f32::consts::PI {
            *phase -= 2.0 * std::f32::consts::PI;
        }
        let v = phase.sin() * amp;
        [v, v]
    }

    #[test]
    fn mono_mix_centers_system_and_microphone() {
        // Stereo PC sound (left only) and centered microphone average to the
        // middle of both sources, scaled by their volumes.
        let out = mix_sample([0.8, 0.4], [0.2, 0.2], 1.0, 1.0, true);
        assert!((out[0] - 0.8).abs() < 1e-6);
        assert_eq!(out[0], out[1]);
        let out = mix_sample([1.0, 0.0], [0.0, 0.0], 0.5, 1.0, true);
        assert!((out[0] - 0.25).abs() < 1e-6);
        let out = mix_sample([1.0, 0.0], [0.0, 0.0], 0.5, 0.22, true);
        assert!((out[0] - 0.25).abs() < 1e-6);
        // Stereo keeps the channels separate.
        let out = mix_sample([0.8, 0.4], [0.2, 0.1], 1.0, 1.0, false);
        assert!((out[0] - 1.0).abs() < 1e-6);
        assert!((out[1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn separate_track_mono_and_ptt_apply_to_microphone_only() {
        // Stereo track keeps left and right separately, mono averages them.
        let stereo = track_sample([0.8, 0.4], 1.0, false);
        assert!((stereo[0] - 0.8).abs() < 1e-6 && (stereo[1] - 0.4).abs() < 1e-6);
        let mono = track_sample([0.8, 0.4], 1.0, true);
        assert!((mono[0] - 0.6).abs() < 1e-6);
        assert_eq!(mono[0], mono[1]);
        // Push-to-talk gate closed: the microphone frame is zero, while the
        // game track frame keeps the PC sound.
        let mut gate = PttGate::new(48_000);
        let gain = gate.process(false);
        let mic = track_sample([0.9 * gain, 0.9 * gain], 1.0, true);
        let game = track_sample([0.9, 0.9], 1.0, true);
        assert_eq!(mic, [0.0, 0.0]);
        assert!((game[0] - 0.9).abs() < 1e-6);
        // Gate held open: microphone signal passes again.
        for _ in 0..600 {
            gate.process(true);
        }
        let gain = gate.process(true);
        assert_eq!(gain, 1.0);
        let mic = track_sample([0.5 * gain, 0.5 * gain], 1.0, true);
        assert!((mic[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn ptt_gate_is_smooth_and_releases_fully() {
        let mut gate = PttGate::new(48_000);
        assert_eq!(gate.process(false), 0.0);
        let first = gate.process(true);
        assert!(first > 0.0 && first < 0.01, "first sample should fade in");
        let mut prev = first;
        for _ in 0..479 {
            let g = gate.process(true);
            assert!(g >= prev);
            assert!(g - prev <= 0.01);
            prev = g;
        }
        assert!(gate.gain() > 0.99, "held for 10 ms should be open");
        assert_eq!(gate.process(true), 1.0);
        // Release fades out instead of cutting hard.
        let first_rel = gate.process(false);
        assert!(first_rel < 1.0 && first_rel > 0.99);
        let mut prev = first_rel;
        for _ in 0..479 {
            let g = gate.process(false);
            assert!(g <= prev);
            prev = g;
        }
        assert!(gate.gain() < 0.8, "10 ms release should be partly faded");
        for _ in 0..1200 {
            gate.process(false);
        }
        assert_eq!(gate.gain(), 0.0);
        // Held again opens from silence.
        let mut last = 0.0;
        for _ in 0..500 {
            last = gate.process(true);
        }
        assert_eq!(last, 1.0);
        // Global held flag is off by default.
        set_ptt_held(false);
        assert!(!ptt_held());
        set_ptt_held(true);
        assert!(ptt_held());
        set_ptt_held(false);
        assert!(!ptt_held());
    }

    #[test]
    fn noise_filter_removes_dc_and_opens_for_speech() {
        let mut filter = NoiseFilter::new(48_000);
        // Constant offset (DC) is removed by the high-pass; after the initial
        // step the gate closes again on the settled signal.
        let mut last = [0.0f32; 2];
        for _ in 0..48_000 {
            last = filter.process([0.5, 0.5]);
        }
        assert!(last[0].abs() < 0.01 && last[1].abs() < 0.01);
        assert!(!filter.is_open(), "DC must not hold the gate open");

        // Loud speech-band signal opens the gate and passes through.
        let mut phase = 0.0;
        let mut peak = 0.0f32;
        for _ in 0..9_600 {
            let frame = sine_frame(&mut phase, 0.5, 48_000.0, 1_000.0);
            let out = filter.process(frame);
            peak = peak.max(out[0].abs());
        }
        assert!(filter.is_open());
        assert!(filter.gate() > 0.99);
        assert!(peak > 0.2, "speech signal should pass, peak {peak}");
    }

    #[test]
    fn noise_filter_holds_low_noise_and_releases_softly() {
        let mut filter = NoiseFilter::new(48_000);
        // Very low steady noise stays below the open threshold.
        let mut phase = 0.0;
        let mut peak = 0.0f32;
        for _ in 0..9_600 {
            let frame = sine_frame(&mut phase, 0.0005, 48_000.0, 1_000.0);
            let out = filter.process(frame);
            peak = peak.max(out[0].abs());
        }
        assert!(!filter.is_open());
        assert!(filter.gate() < 0.01);
        assert!(peak < 0.0005, "background noise should be suppressed");

        // Open with loud speech, then remove it: the gate fades out smoothly.
        let mut phase = 0.0;
        for _ in 0..9_600 {
            filter.process(sine_frame(&mut phase, 0.5, 48_000.0, 1_000.0));
        }
        assert!(filter.is_open());
        let mut last_gate = filter.gate();
        let mut max_drop = 0.0f32;
        // The envelope decays first; after ~0.75 s the gate is visibly closing.
        for _ in 0..36_000 {
            let frame = sine_frame(&mut phase, 0.0, 48_000.0, 1_000.0);
            let _ = filter.process(frame);
            let drop = last_gate - filter.gate();
            max_drop = max_drop.max(drop);
            last_gate = filter.gate();
        }
        assert!(filter.gate() < 0.95, "gate should start closing after speech");
        assert!(filter.gate() > 0.3, "release is soft, not an instant cut");
        assert!(max_drop < 0.05);
        // After long silence the gate is fully closed.
        for _ in 0..(48_000 * 3) {
            filter.process([0.0, 0.0]);
        }
        assert!(!filter.is_open());
        assert!(filter.gate() < 0.01);
    }
}
