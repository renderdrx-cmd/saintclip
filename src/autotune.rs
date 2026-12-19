//! Auto-Einrichtung ("PC einrichten"): erkennt CPU-Kerne, RAM, GPU und
//! verfuegbare Media-Foundation-Encoder und waehlt daraus Aufloesung, FPS,
//! Bitrate, Qualitaet, Encoder und Puffergroesse.
//!
//! `detect()` nutzt Windows-APIs, `recommend()` ist reine Logik und wird in
//! den Tests mit synthetischen Systemdaten geprueft.

use crate::config::Config;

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
    // Media Foundation ist durch die Engine bereits initialisiert; der Aufruf
    // ist idempotent und schadet nicht.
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

/// Waehlt Einstellungen passend zum System. Gibt die neue Konfiguration und
/// einen kurzen Erklaersatz zurueck. Reihenfolge/Clip-Laenge, Speicherort,
/// Audio, Hotkey, Monitor und Toast bleiben unveraendert.
pub fn recommend(
    sys: &SystemInfo,
    monitor_w: u32,
    monitor_h: u32,
    base: &Config,
) -> (Config, String) {
    let mut cfg = base.clone();
    let hw_available = !sys.hw_encoders.is_empty();
    let cores = sys.cores.max(1);
    let ram = sys.ram_gb;
    let src_w = (monitor_w.max(2)) & !1;
    let src_h = (monitor_h.max(2)) & !1;

    let (resolution, fps, quality, encoder, enc_label) = if hw_available
        && sys.gpu_discrete
        && sys.gpu_vram_gb >= 4.0
        && ram >= 15.0
        && cores >= 8
    {
        let res = if src_h <= 1440 { "source" } else { "1080p" };
        (res, 60, "high", "hardware", "Hardware")
    } else if hw_available
        && sys.gpu_discrete
        && sys.gpu_vram_gb >= 2.0
        && ram >= 7.5
        && cores >= 4
    {
        let res = if src_h >= 1080 { "1080p" } else { "source" };
        (res, 30, "high", "hardware", "Hardware")
    } else if hw_available && ram >= 7.5 && cores >= 4 {
        ("720p", 30, "medium", "hardware", "Hardware")
    } else if hw_available {
        ("720p", 30, "low", "hardware", "Hardware")
    } else if cores >= 8 && ram >= 15.0 {
        ("720p", 30, "medium", "software", "Software")
    } else if cores >= 4 && ram >= 7.5 {
        ("720p", 30, "low", "software", "Software")
    } else {
        ("480p", 30, "low", "software", "Software")
    };

    cfg.resolution = resolution.to_string();
    cfg.fps = fps;
    cfg.quality = quality.to_string();
    cfg.encoder = encoder.to_string();

    // Bitrate explizit aus Qualitaet/Aufloesung/FPS berechnen und eintragen.
    cfg.bitrate_mbps = None;
    let target = cfg.target_dimensions(src_w, src_h);
    let bps = cfg.bitrate_bps(target.width, target.height);
    let mbps = ((bps as f64 / 1_000_000.0).round() as u32).clamp(2, 40);
    cfg.bitrate_mbps = Some(mbps);

    // RAM-Limit: Clip + Reserve muss mit etwas Luft hineinpassen.
    let bytes_per_sec = (mbps as f64 * 1_000_000.0 + cfg.audio_bitrate_bps() as f64) / 8.0;
    let need = (bytes_per_sec * (cfg.clip_seconds as f64 + 10.0) / (1024.0 * 1024.0) * 1.15 + 24.0)
        .ceil() as u32;
    cfg.buffer_mb = round_up_16(need).clamp(crate::config::MIN_BUFFER_MB, crate::config::MAX_BUFFER_MB);
    cfg.sanitize();

    let res_label = match cfg.resolution.as_str() {
        "source" => format!("Quelle ({}×{})", target.width, target.height),
        other => other.to_string(),
    };
    let gpu = short_gpu(&sys.gpu_name);
    let sentence = format!(
        "{res_label} · {fps} fps · {mbps} Mbit/s · {enc_label}-Encoder ({gpu}) · Puffer {} MB",
        cfg.buffer_mb
    );
    (cfg, sentence)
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

    #[test]
    fn strong_pc_gets_high_settings() {
        let (cfg, text) = recommend(&sys(12, 32.0, 8.0, true, true), 2560, 1440, &Config::default());
        assert_eq!(cfg.resolution, "source");
        assert_eq!(cfg.fps, 60);
        assert_eq!(cfg.quality, "high");
        assert_eq!(cfg.encoder, "hardware");
        assert!(cfg.bitrate_mbps.unwrap() >= 10);
        assert!(cfg.buffer_mb >= 64 && cfg.buffer_mb <= 1024);
        assert!(text.contains("60 fps"));
        assert!(text.contains("Hardware"));
    }

    #[test]
    fn mid_pc_gets_1080p30() {
        let (cfg, _) = recommend(&sys(6, 16.0, 4.0, true, true), 1920, 1080, &Config::default());
        assert_eq!(cfg.resolution, "1080p");
        assert_eq!(cfg.fps, 30);
        assert_eq!(cfg.encoder, "hardware");
    }

    #[test]
    fn weak_no_hw_pc_gets_software_and_720p_or_lower() {
        let (cfg, text) = recommend(&sys(2, 4.0, 0.0, false, false), 1920, 1080, &Config::default());
        assert_eq!(cfg.resolution, "480p");
        assert_eq!(cfg.fps, 30);
        assert_eq!(cfg.encoder, "software");
        assert_eq!(cfg.quality, "low");
        assert!(text.contains("Software"));
        assert!(cfg.buffer_mb >= 64);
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
