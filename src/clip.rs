//! Clip-Erzeugung: fertige Pakete aus dem Ringpuffer zu einer MP4-Datei
//! zusammensetzen und speichern. Hier wird nichts nachkodiert.

use crate::buffer::EncodedSample;
use crate::mp4::{build_mp4, Mp4AudioInput, Mp4VideoInput, AAC_LC_48K_STEREO_ASC, AAC_SAMPLES_PER_FRAME};
use crate::util::file_timestamp;
use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Alle Daten, die fuer einen Clip gebraucht werden.
pub struct ClipInput<'a> {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sps: &'a [u8],
    pub pps: &'a [u8],
    pub video_samples: &'a [EncodedSample],
    pub audio_samples: Option<&'a [EncodedSample]>,
    pub audio_bitrate_bps: u32,
}

/// Baut die MP4-Bytes fuer einen Clip (ohne Nachkodieren).
pub fn assemble_clip(input: &ClipInput<'_>) -> Result<Vec<u8>> {
    let video = Mp4VideoInput {
        width: input.width,
        height: input.height,
        fps: input.fps,
        sps: input.sps.to_vec(),
        pps: input.pps.to_vec(),
        samples: input.video_samples.to_vec(),
    };
    let audio = input
        .audio_samples
        .filter(|s| !s.is_empty())
        .map(|samples| Mp4AudioInput {
            sample_rate: 48_000,
            channels: 2,
            asc: AAC_LC_48K_STEREO_ASC.to_vec(),
            bitrate_bps: input.audio_bitrate_bps.max(64_000),
            samples: samples.to_vec(),
        });
    build_mp4(&video, audio.as_ref())
}

/// Erzeugt einen freien Dateinamen `saintclip_JJJJMMTT_HHMMSS.mp4` (UTC).
pub fn unique_clip_path(save_dir: &Path, now: SystemTime) -> PathBuf {
    let stamp = file_timestamp(now);
    let mut candidate = save_dir.join(format!("saintclip_{stamp}.mp4"));
    let mut n = 2;
    while candidate.exists() {
        candidate = save_dir.join(format!("saintclip_{stamp}_{n}.mp4"));
        n += 1;
    }
    candidate
}

/// Schreibt die MP4-Bytes atomar (erst `.part`, dann Umbenennen) in den Ordner.
pub fn write_clip(save_dir: &Path, bytes: &[u8], now: SystemTime) -> Result<PathBuf> {
    fs::create_dir_all(save_dir)
        .with_context(|| format!("Ordner {} kann nicht angelegt werden", save_dir.display()))?;
    let final_path = unique_clip_path(save_dir, now);
    let part_path = final_path.with_extension("mp4.part");
    {
        let mut f = fs::File::create(&part_path)
            .with_context(|| format!("Datei {} kann nicht angelegt werden", part_path.display()))?;
        f.write_all(bytes)?;
        f.flush()?;
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e).with_context(|| format!("Umbenennen nach {} fehlgeschlagen", final_path.display()));
    }
    Ok(final_path)
}

/// Anzahl Audiopakete fuer die Dauer eines Clips (nur Information).
#[allow(dead_code)]
pub fn audio_frame_count(seconds: f64) -> u64 {
    (seconds * 48_000.0 / AAC_SAMPLES_PER_FRAME as f64).ceil().max(0.0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::EncodedSample;
    use std::time::{Duration, UNIX_EPOCH};

    fn s(pts: i64, data: Vec<u8>, key: bool) -> EncodedSample {
        EncodedSample {
            pts,
            duration: 333_333,
            data,
            keyframe: key,
        }
    }

    #[test]
    fn assemble_and_parse_back() {
        let video = vec![
            s(1_000_000_000, vec![0, 0, 0, 2, 0x65, 0x01], true),
            s(1_033_333_333, vec![0, 0, 0, 2, 0x41, 0x02], false),
        ];
        let audio = vec![s(1_000_000_000, vec![0x21, 0x10, 0x04], false)];
        let bytes = assemble_clip(&ClipInput {
            width: 1280,
            height: 720,
            fps: 30,
            sps: &[0x67, 0x42, 0x00, 0x1E],
            pps: &[0x68, 0xCE, 0x3C, 0x80],
            video_samples: &video,
            audio_samples: Some(&audio),
            audio_bitrate_bps: 160_000,
        })
        .unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
    }

    #[test]
    fn unique_names_do_not_collide() {
        let dir = std::env::temp_dir().join(format!("saintclip_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(1_763_000_000);
        let p1 = unique_clip_path(&dir, now);
        fs::write(&p1, b"x").unwrap();
        let p2 = unique_clip_path(&dir, now);
        assert_ne!(p1, p2);
        assert!(p2.to_string_lossy().ends_with("_2.mp4"));
        let written = write_clip(&dir, b"abc", now).unwrap();
        assert!(written.exists());
        assert_eq!(fs::read(&written).unwrap(), b"abc");
        assert!(!written.with_extension("mp4.part").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_count_math() {
        assert_eq!(audio_frame_count(1.0), 47); // 48000/1024 = 46.875 -> 47
        assert_eq!(audio_frame_count(20.0), 938);
    }
}
