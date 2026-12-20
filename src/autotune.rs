//! Auto-tune ("Auto-tune for this PC"): detects CPU cores, RAM, GPU and
//! available Media Foundation encoders once. From these specs it builds three
//! ready-made profiles (Quality, Balanced, Potato) that fit the PC.
//!
//! `detect()` uses Windows APIs, everything else is pure logic and is checked
//! in the tests with synthetic system data.

use crate::config::{
    Config, Profiles, TuningProfile, DEFAULT_BUFFER_MB, MAX_BITRATE_KBPS, MAX_BUFFER_MB,
    MIN_BITRATE_KBPS, MIN_BUFFER_MB,
};

#[derive(Debug, Clone)]
pub struct SystemInfo {
    pub cores: u32,
    pub ram_gb: f64,
    pub gpu_name: String,
    pub gpu_vram_gb: f64,
    pub gpu_discrete: bool,
    pub hw_encoders: Vec<String>,
    pub sw_encoder: bool,
}

#[cfg(windows)]
pub fn detect() -> SystemInfo {
    use crate::encoder::available_video_encoders;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);

    let mut ram_gb = 0.0f64;
    unsafe {
        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut mem).is_ok() {
            ram_gb = mem.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
        }
    }

    let mut gpu_name = String::new();
    let mut gpu_vram_gb = 0.0f64;
    unsafe {
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            let mut best_vram = 0usize;
            let mut i = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                let is_software = desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
                if is_software {
                    continue;
                }
                let end = desc
                    .Description
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end]);
                let vram = desc.DedicatedVideoMemory;
                if vram >= best_vram && !name.trim().is_empty() {
                    best_vram = vram;
                    gpu_name = name;
                    gpu_vram_gb = vram as f64 / (1024.0 * 1024.0 * 1024.0);
                }
                if i > 16 {
                    break;
                }
            }
        }
    }
    // Media Foundation is already initialized by the engine; the call
    // is idempotent and harmless.
    unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    }
    let encoders = available_video_encoders("auto");
    let hw_encoders: Vec<String> = encoders
        .iter()
        .filter(|(_, hw)| *hw)
        .map(|(name, _)| name.clone())
        .collect();
    let sw_encoder = encoders.iter().any(|(_, hw)| !*hw);

    SystemInfo {
        cores,
        ram_gb,
        gpu_name,
        gpu_vram_gb,
        gpu_discrete: gpu_vram_gb >= 1.0,
        hw_encoders,
        sw_encoder,
    }
}

#[cfg(not(windows))]
pub fn detect() -> SystemInfo {
    SystemInfo {
        cores: 4,
        ram_gb: 8.0,
        gpu_name: String::new(),
        gpu_vram_gb: 0.0,
        gpu_discrete: false,
        hw_encoders: Vec::new(),
        sw_encoder: true,
    }
}

fn short_gpu(name: &str) -> String {
    let n = name.trim();
    if n.is_empty() {
        return "GPU".to_string();
    }
    n.chars().take(24).collect()
}

fn round_up_16(v: u32) -> u32 {
    ((v + 15) / 16) * 16
}

/// Strong PC: hardware encoder, discrete GPU with enough VRAM, 8+ cores, 16 GB RAM.
fn is_strong(sys: &SystemInfo) -> bool {
    !sys.hw_encoders.is_empty()
        && sys.gpu_discrete
        && sys.gpu_vram_gb >= 4.0
        && sys.ram_gb >= 15.0
        && sys.cores >= 8
}

/// Mid PC: hardware encoder, dedicated GPU with 2+ GB VRAM, 4+ cores, 8 GB RAM.
fn is_mid(sys: &SystemInfo) -> bool {
    !sys.hw_encoders.is_empty()
        && sys.gpu_discrete
        && sys.gpu_vram_gb >= 2.0
        && sys.ram_gb >= 7.5
        && sys.cores >= 4
}

/// Decent CPU-only PC (no hardware encoder, but 8+ cores and 16 GB RAM).
fn is_strong_cpu(sys: &SystemInfo) -> bool {
    sys.cores >= 8 && sys.ram_gb >= 15.0
}

fn has_hw(sys: &SystemInfo) -> bool {
    !sys.hw_encoders.is_empty()
}

/// Encoder mode for the profile: hardware encoding removes load from the CPU.
fn encoder_for(sys: &SystemInfo) -> &'static str {
    if has_hw(sys) {
        "hardware"
    } else {
        "software"
    }
}

/// Bitrate in kbit/s from resolution, quality and FPS. Values are rounded to
/// 500 kbit/s so they are easy to read and edit.
fn bitrate_kbps(resolution: &str, quality: &str, fps: u32, monitor_w: u32, monitor_h: u32) -> u32 {
    let cap_h = if resolution == "source" {
        monitor_h.max(120)
    } else {
        resolution
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u32>()
            .ok()
            .filter(|h| *h >= 120)
            .unwrap_or(1080)
    };
    // 16:9 width, capped to the monitor width for "source".
    let mut w = ((cap_h as u64 * 16 + 8) / 9) as u32;
    let mut h = cap_h;
    if resolution == "source" {
        let mw = monitor_w.max(2);
        let mh = monitor_h.max(2);
        if w > mw {
            w = mw;
            h = ((mw as u64 * 9 + 8) / 16) as u32;
        } else if h > mh {
            h = mh;
            w = mw;
        }
    }
    let bpp = match quality {
        "low" => 0.055,
        "medium" => 0.085,
        "high" => 0.125,
        "ultra" => 0.180,
        _ => 0.085,
    };
    let raw = w as f64 * h as f64 * fps.max(1) as f64 * bpp / 1000.0;
    let rounded = ((raw / 500.0).round() * 500.0) as u32;
    // Low resolutions stay readable even with VBR headroom.
    let min = if cap_h <= 480 { 800 } else { 1000 };
    rounded.clamp(min.max(MIN_BITRATE_KBPS), MAX_BITRATE_KBPS)
}

/// Ring buffer RAM: clip length (60 s incl. extra hotkeys) + 10 s reserve,
/// plus headroom. Rounded up to 16 MB.
fn buffer_mb_for(bitrate_kbps: u32, audio_bitrate_kbps: u32) -> u32 {
    let bytes_per_sec = (bitrate_kbps as f64 + audio_bitrate_kbps as f64) * 1000.0 / 8.0;
    let need = (bytes_per_sec * 70.0 / (1024.0 * 1024.0) * 1.15 + 24.0).ceil() as u32;
    round_up_16(need).clamp(MIN_BUFFER_MB, MAX_BUFFER_MB)
}

fn make_profile(
    resolution: &str,
    fps: u32,
    quality: &str,
    encoder: &str,
    monitor_w: u32,
    monitor_h: u32,
) -> TuningProfile {
    let kbps = bitrate_kbps(resolution, quality, fps, monitor_w, monitor_h);
    let mut p = TuningProfile {
        resolution: resolution.to_string(),
        fps,
        bitrate_kbps: kbps,
        encoder: encoder.to_string(),
        quality: quality.to_string(),
        buffer_mb: buffer_mb_for(kbps, 192),
    };
    p.sanitize();
    p
}

/// Builds the three profiles (Quality, Balanced, Potato) that fit the PC.
/// All values (resolution, FPS, bitrate, encoder, quality, buffer) are set.
///
/// - Quality: source resolution, 60-120 fps, high bitrate, GPU encoder if available.
/// - Balanced: near source resolution, 60 fps (30 fps if the CPU must encode),
///   medium bitrate and quality.
/// - Potato: lowest acceptable setting, at most 720p and 30 fps, low bitrate.
pub fn profiles_for(sys: &SystemInfo, monitor_w: u32, monitor_h: u32) -> Profiles {
    let enc = encoder_for(sys);
    let hw = has_hw(sys);
    let cores = sys.cores.max(1);
    let ram = sys.ram_gb;
    // "Near source": keep the source resolution up to 1080p, cap higher monitors to 1080p.
    let near_source = if monitor_h <= 1080 { "source" } else { "1080p" };

    // ---- Quality: packs on at resolution, FPS and bitrate ----
    let (q_res, q_fps) = if is_strong(sys) {
        ("source", 120)
    } else if is_mid(sys) {
        ("source", 60)
    } else if hw {
        ("source", 60)
    } else if is_strong_cpu(sys) {
        ("source", 60)
    } else if cores >= 4 && ram >= 7.5 {
        ("1080p", 30)
    } else {
        ("720p", 30)
    };

    // ---- Balanced: good quality, FPS touched only a little ----
    let (b_res, b_fps, b_quality) = if is_strong(sys) || is_mid(sys) {
        (near_source, 60, "medium")
    } else if hw && cores >= 4 && ram >= 7.5 {
        ("1080p", 60, "medium")
    } else if hw {
        ("720p", 30, "low")
    } else if is_strong_cpu(sys) {
        ("1080p", 30, "medium")
    } else if cores >= 4 && ram >= 7.5 {
        ("720p", 30, "low")
    } else {
        ("540p", 30, "low")
    };
    let balanced = make_profile(b_res, b_fps, b_quality, enc, monitor_w, monitor_h);

    // Quality always uses "high" and at least twice the Balanced bitrate, so it
    // stays clearly better than Balanced on every PC class.
    let mut quality = make_profile(q_res, q_fps, "high", enc, monitor_w, monitor_h);
    let q_min_kbps = balanced.bitrate_kbps.saturating_mul(2).min(MAX_BITRATE_KBPS);
    if quality.bitrate_kbps < q_min_kbps {
        quality.bitrate_kbps = q_min_kbps;
        quality.buffer_mb = buffer_mb_for(quality.bitrate_kbps, 192);
        quality.sanitize();
    }

    // ---- Potato: the lowest acceptable setting ----
    let t_res = if cores < 4 || ram < 7.5 {
        "360p"
    } else if hw || cores >= 8 {
        "720p"
    } else {
        "540p"
    };
    let potato = make_profile(t_res, 30, "low", enc, monitor_w, monitor_h);

    Profiles {
        quality,
        balanced,
        potato,
    }
}

/// Chooses the profile that fits the PC best: Quality on strong PCs,
/// Balanced on mid PCs and Potato on weak PCs.
pub fn recommend_profile(sys: &SystemInfo) -> &'static str {
    if is_strong(sys) {
        "quality"
    } else if is_mid(sys) || is_strong_cpu(sys) || (has_hw(sys) && sys.cores >= 4 && sys.ram_gb >= 7.5) {
        "balanced"
    } else {
        "potato"
    }
}

pub fn profile_label(name: &str) -> &'static str {
    match name {
        "quality" => "Quality",
        "balanced" | "performance" => "Balanced",
        "potato" => "Potato",
        _ => "Custom",
    }
}

fn resolution_dims(profile: &TuningProfile, monitor_w: u32, monitor_h: u32) -> (u32, u32) {
    let cfg = Config {
        resolution: profile.resolution.clone(),
        aspect_ratio: "monitor".to_string(),
        ..Config::default()
    };
    let d = cfg.target_dimensions(monitor_w.max(2), monitor_h.max(2));
    (d.width, d.height)
}

/// One-line description of a profile for the settings page.
pub fn profile_summary(profile: &TuningProfile, monitor_w: u32, monitor_h: u32) -> String {
    let (w, h) = resolution_dims(profile, monitor_w, monitor_h);
    let enc = if profile.encoder == "software" { "CPU" } else { "GPU" };
    format!(
        "{}×{} · {} fps · {} kbit/s · {} encoder · {} · buffer {} MB",
        w, h, profile.fps, profile.bitrate_kbps, enc, profile.quality, profile.buffer_mb
    )
}

/// Applies the profile that fits the PC best. Returns the new configuration
/// and a short confirmation sentence. Order/clip length, save folder, audio,
/// hotkeys, monitor and toast stay unchanged.
pub fn recommend(
    sys: &SystemInfo,
    monitor_w: u32,
    monitor_h: u32,
    base: &Config,
) -> (Config, String) {
    let profiles = profiles_for(sys, monitor_w, monitor_h);
    let name = recommend_profile(sys);
    let profile = profiles.get(name).cloned().unwrap_or_default();
    let mut cfg = base.clone();
    cfg.profiles = profiles;
    cfg.apply_profile(&profile, name);
    cfg.sanitize();

    let (w, h) = resolution_dims(&profile, monitor_w, monitor_h);
    let enc = if profile.encoder == "software" { "CPU" } else { "GPU" };
    let gpu = short_gpu(&sys.gpu_name);
    let sentence = format!(
        "Applied: {} profile ({}×{}, {} fps, {} kbit/s, {} encoder, buffer {} MB, {})",
        profile_label(name),
        w,
        h,
        profile.fps,
        profile.bitrate_kbps,
        enc,
        cfg.buffer_mb,
        gpu
    );
    (cfg, sentence)
}

/// Unused default helper kept small for tests and future tuning presets.
#[allow(dead_code)]
pub fn default_profile() -> TuningProfile {
    let mut p = TuningProfile::default();
    p.buffer_mb = DEFAULT_BUFFER_MB;
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys(cores: u32, ram: f64, vram: f64, discrete: bool, hw: bool) -> SystemInfo {
        SystemInfo {
            cores,
            ram_gb: ram,
            gpu_name: "Test GPU".into(),
            gpu_vram_gb: vram,
            gpu_discrete: discrete,
            hw_encoders: if hw { vec!["Test H264 MFT".into()] } else { Vec::new() },
            sw_encoder: true,
        }
    }

    fn res_height(p: &TuningProfile, monitor_h: u32) -> u32 {
        if p.resolution == "source" {
            monitor_h
        } else {
            p.resolution
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse()
                .unwrap()
        }
    }

    #[test]
    fn strong_pc_gets_quality_profile() {
        let s = sys(12, 32.0, 8.0, true, true);
        assert_eq!(recommend_profile(&s), "quality");
        let (cfg, text) = recommend(&s, 2560, 1440, &Config::default());
        assert_eq!(cfg.active_profile, "quality");
        assert_eq!(cfg.resolution, "source");
        assert!(cfg.fps >= 60);
        assert_eq!(cfg.quality, "high");
        assert_eq!(cfg.encoder, "hardware");
        assert!(cfg.bitrate_kbps >= 10_000);
        assert!(cfg.buffer_mb >= 64 && cfg.buffer_mb <= 1024);
        assert!(text.starts_with("Applied: Quality profile"));
        assert!(text.contains("fps"));
    }

    #[test]
    fn mid_pc_gets_balanced_profile() {
        let s = sys(6, 16.0, 4.0, true, true);
        assert_eq!(recommend_profile(&s), "balanced");
        let (cfg, text) = recommend(&s, 1920, 1080, &Config::default());
        assert_eq!(cfg.active_profile, "balanced");
        assert_eq!(cfg.resolution, "source");
        assert_eq!(cfg.fps, 60);
        assert_eq!(cfg.encoder, "hardware");
        assert_eq!(cfg.quality, "medium");
        assert!(cfg.bitrate_kbps >= 5000 && cfg.bitrate_kbps <= 20_000);
        assert!(text.starts_with("Applied: Balanced profile"));
        assert!(!text.contains("Performance"));
    }

    #[test]
    fn weak_no_hw_pc_gets_potato_profile() {
        let s = sys(2, 4.0, 0.0, false, false);
        assert_eq!(recommend_profile(&s), "potato");
        let (cfg, text) = recommend(&s, 1920, 1080, &Config::default());
        assert_eq!(cfg.active_profile, "potato");
        assert_eq!(cfg.resolution, "360p");
        assert_eq!(cfg.fps, 30);
        assert_eq!(cfg.encoder, "software");
        assert_eq!(cfg.quality, "low");
        assert!(cfg.bitrate_kbps <= 2000);
        assert!(text.contains("Potato profile"));
        assert!(cfg.buffer_mb >= 64);
    }

    #[test]
    fn all_three_profiles_fit_the_specs() {
        for (s, mw, mh) in [
            (sys(12, 32.0, 8.0, true, true), 2560, 1440),
            (sys(6, 16.0, 4.0, true, true), 1920, 1080),
            (sys(4, 8.0, 0.0, false, true), 1920, 1080),
            (sys(8, 16.0, 0.0, false, false), 1920, 1080),
            (sys(2, 4.0, 0.0, false, false), 1920, 1080),
        ] {
            let p = profiles_for(&s, mw, mh);
            let hw = has_hw(&s);
            // All three profiles are complete and valid.
            for prof in [&p.quality, &p.balanced, &p.potato] {
                assert!(!prof.resolution.is_empty());
                assert!(prof.fps >= 15 && prof.fps <= 120);
                assert!(prof.bitrate_kbps >= MIN_BITRATE_KBPS && prof.bitrate_kbps <= MAX_BITRATE_KBPS);
                assert!(prof.buffer_mb >= MIN_BUFFER_MB && prof.buffer_mb <= MAX_BUFFER_MB);
                assert_eq!(prof.encoder, if hw { "hardware" } else { "software" });
                assert!(["low", "medium", "high", "ultra"].contains(&prof.quality.as_str()));
            }
            // Potato is the lowest acceptable: at most 720p and 30 fps.
            assert!(res_height(&p.potato, mh) <= 720);
            assert!(p.potato.fps <= 30);
            assert_eq!(p.potato.quality, "low");
            // Balanced sits between Quality and Potato.
            assert!(p.balanced.bitrate_kbps >= p.potato.bitrate_kbps);
            assert!(p.quality.bitrate_kbps >= p.balanced.bitrate_kbps);
            assert!(p.quality.fps >= p.balanced.fps);
            assert!(p.balanced.fps >= p.potato.fps);
            assert!(res_height(&p.quality, mh) >= res_height(&p.balanced, mh));
            assert!(res_height(&p.balanced, mh) >= res_height(&p.potato, mh));
        }

        // Strong PC: Quality uses source and 120 fps, Balanced 60 fps.
        let strong = profiles_for(&sys(12, 32.0, 8.0, true, true), 2560, 1440);
        assert_eq!(strong.quality.resolution, "source");
        assert!(strong.quality.fps >= 60);
        assert_eq!(strong.quality.encoder, "hardware");
        assert_eq!(strong.balanced.resolution, "1080p");
        assert_eq!(strong.balanced.fps, 60);
        assert_eq!(strong.balanced.quality, "medium");
        assert_eq!(strong.potato.resolution, "720p");
        assert_eq!(strong.potato.fps, 30);
        assert!(strong.quality.bitrate_kbps > strong.balanced.bitrate_kbps);
        assert!(strong.balanced.bitrate_kbps > strong.potato.bitrate_kbps);

        // Mid PC: Quality source 60 fps, Balanced source 60 fps medium bitrate.
        let mid = profiles_for(&sys(6, 16.0, 4.0, true, true), 1920, 1080);
        assert_eq!(mid.quality.resolution, "source");
        assert_eq!(mid.quality.fps, 60);
        assert_eq!(mid.balanced.resolution, "source");
        assert_eq!(mid.balanced.fps, 60);
        assert!(mid.quality.bitrate_kbps > mid.balanced.bitrate_kbps);

        // Weak PC: software encoder, Potato 360p 30 fps.
        let weak = profiles_for(&sys(2, 4.0, 0.0, false, false), 1920, 1080);
        assert_eq!(weak.quality.encoder, "software");
        assert_eq!(weak.balanced.encoder, "software");
        assert_eq!(weak.potato.resolution, "360p");
        assert_eq!(weak.potato.fps, 30);
    }

    #[test]
    fn cpu_only_strong_pc_gets_balanced_profile() {
        let s = sys(8, 16.0, 0.0, false, false);
        assert_eq!(recommend_profile(&s), "balanced");
        let p = profiles_for(&s, 1920, 1080);
        assert_eq!(p.quality.resolution, "source");
        assert_eq!(p.quality.fps, 60);
        assert_eq!(p.quality.encoder, "software");
        assert_eq!(p.balanced.resolution, "1080p");
        assert_eq!(p.balanced.fps, 30);
        assert_eq!(p.balanced.encoder, "software");
        assert_eq!(p.potato.resolution, "720p");
        assert_eq!(p.potato.fps, 30);
    }

    #[test]
    fn quality_is_high_and_above_balanced_on_every_pc() {
        let cases = [
            (sys(12, 32.0, 8.0, true, true), 2560, 1440),
            (sys(12, 15.7, 0.0, false, true), 1920, 1080),
            (sys(6, 16.0, 4.0, true, true), 1920, 1080),
            (sys(4, 8.0, 0.0, false, true), 1920, 1080),
            (sys(8, 16.0, 0.0, false, false), 1920, 1080),
            (sys(4, 8.0, 0.0, false, false), 1920, 1080),
            (sys(2, 4.0, 0.0, false, false), 1920, 1080),
        ];
        for (s, mw, mh) in cases {
            let p = profiles_for(&s, mw, mh);
            assert_eq!(p.quality.quality, "high");
            assert!(p.quality.bitrate_kbps >= p.balanced.bitrate_kbps * 2);
            assert!(p.quality.bitrate_kbps > p.balanced.bitrate_kbps);
        }
        // Integrated GPU with hardware encoder on a 1080p monitor.
        let s = sys(12, 15.7, 0.0, false, true);
        let p = profiles_for(&s, 1920, 1080);
        assert_eq!(p.quality.resolution, "source");
        assert_eq!(p.quality.fps, 60);
        assert_eq!(p.quality.quality, "high");
        assert_eq!(p.quality.bitrate_kbps, 21_000);
        // Integrated GPU without dedicated VRAM keeps Balanced at 1080p,
        // while Quality always uses the source resolution.
        assert_eq!(p.balanced.resolution, "1080p");
        assert_eq!(p.balanced.fps, 60);
        assert_eq!(p.balanced.quality, "medium");
        assert_eq!(p.balanced.bitrate_kbps, 10_500);
        assert_eq!(p.potato.resolution, "720p");
        assert_eq!(p.potato.fps, 30);
        assert_eq!(p.potato.quality, "low");
        assert_eq!(p.potato.bitrate_kbps, 1_500);
    }

    #[test]
    fn legacy_performance_profile_maps_to_balanced() {
        let mut c = Config::default();
        c.active_profile = "performance".into();
        c.sanitize();
        assert_eq!(c.active_profile, "balanced");
        assert!(c.profiles.get("balanced").is_some());
        assert_eq!(profile_label("performance"), "Balanced");
    }

    #[test]
    fn base_settings_like_clip_and_audio_survive() {
        let mut base = Config::default();
        base.clip_seconds = 45;
        base.audio_bitrate_kbps = 256;
        base.save_dir = "D:\\Clips".into();
        base.toast = false;
        let (cfg, _) = recommend(&sys(8, 16.0, 4.0, true, true), 1920, 1080, &base);
        assert_eq!(cfg.clip_seconds, 45);
        assert_eq!(cfg.audio_bitrate_kbps, 256);
        assert_eq!(cfg.save_dir, "D:\\Clips");
        assert!(!cfg.toast);
    }
}
