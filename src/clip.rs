//! Clip creation: assemble finished packets from the ring buffer into one MP4
//! file and save it. Nothing is re-encoded here.

use crate::buffer::EncodedSample;
use crate::mp4::{
    build_mp4_tracks_ref, Mp4AudioInput, Mp4VideoRef, AAC_LC_48K_MONO_ASC, AAC_LC_48K_STEREO_ASC,
    AAC_SAMPLES_PER_FRAME,
};
use crate::util::file_timestamp;
use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// All data needed for one clip.
pub struct ClipInput<'a> {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sps: &'a [u8],
    pub pps: &'a [u8],
    pub video_samples: &'a [EncodedSample],
    /// Track 1: PC/game sound (or the mixed track when separate tracks are off).
    pub audio_samples: Option<&'a [EncodedSample]>,
    /// Track 2: microphone, only when separate audio tracks are on.
    pub audio_samples_mic: Option<&'a [EncodedSample]>,
    pub audio_bitrate_bps: u32,
    /// 1 = mono, 2 = stereo (must match the encoded AAC frames).
    pub audio_channels: u16,
    /// One raw silent AAC frame for padding missing audio frames.
    pub silent_aac: Option<&'a [u8]>,
    /// Emit the main audio track even when it has no samples yet (the audio
    /// pipeline is online but has restarted just before the save). The track
    /// is then built from silent AAC frames to the full video length.
    pub force_audio_track: bool,
}

/// Duration of one AAC frame at 48 kHz / 1024 samples (100 ns units).
const AAC_FRAME_100NS: i64 = 213_333;

/// Builds one MP4 audio track, padded with silent frames to the video length.
/// When `force` is true an empty sample list becomes a fully silent track.
fn build_audio_track(
    samples: &[EncodedSample],
    channels: u16,
    bitrate_bps: u32,
    duration_100ns: i64,
    silent_aac: Option<&[u8]>,
    force: bool,
) -> Option<Mp4AudioInput> {
    if samples.is_empty() && (!force || silent_aac.is_none()) {
        return None;
    }
    let target = (((duration_100ns.max(1) as f64 / 10_000_000.0) * 48_000.0 / 1024.0).round()
        .max(1.0)) as usize;
    let mut out: Vec<EncodedSample> = samples.to_vec();
    // Never longer than the video: more real samples than the video needs are
    // cut to the video length (same rule as the long recording).
    if out.len() > target {
        out.truncate(target);
    }
    if let Some(silent) = silent_aac {
        let mut next_pts = out
            .last()
            .map(|s| s.pts.saturating_add(AAC_FRAME_100NS))
            .unwrap_or(0);
        while out.len() < target {
            out.push(EncodedSample {
                pts: next_pts,
                duration: AAC_FRAME_100NS,
                data: silent.to_vec(),
                keyframe: true,
                audio_system_peak: 0.0,
                audio_mic_peak: 0.0,
                black: false,
            });
            next_pts = next_pts.saturating_add(AAC_FRAME_100NS);
        }
    }
    let mono = channels == 1;
    Some(Mp4AudioInput {
        sample_rate: 48_000,
        channels: if mono { 1 } else { 2 },
        asc: if mono {
            AAC_LC_48K_MONO_ASC.to_vec()
        } else {
            AAC_LC_48K_STEREO_ASC.to_vec()
        },
        bitrate_bps: bitrate_bps.max(64_000),
        samples: out,
    })
}

/// Builds the MP4 bytes for a clip (no re-encode).
pub fn assemble_clip(input: &ClipInput<'_>) -> Result<Vec<u8>> {
    // Borrow the ring/recording samples: copying all encoded video bytes here
    // would double memory use for every clip and long recording.
    let video = Mp4VideoRef {
        width: input.width,
        height: input.height,
        fps: input.fps,
        sps: input.sps,
        pps: input.pps,
        samples: input.video_samples,
    };
    // Video duration: first to last timestamp plus one frame for the last sample.
    let frame_dur = (10_000_000 / input.fps.max(1) as i64).max(1);
    let video_duration = match (input.video_samples.first(), input.video_samples.last()) {
        (Some(first), Some(last)) => {
            (last.pts - first.pts).max(0).saturating_add(frame_dur.max(1))
        }
        _ => 0,
    };
    let mut audios: Vec<Mp4AudioInput> = Vec::new();
    let game = input.audio_samples.unwrap_or(&[]);
    let separate = input.audio_samples_mic.is_some();
    if let Some(track) = build_audio_track(
        game,
        input.audio_channels,
        input.audio_bitrate_bps,
        video_duration,
        input.silent_aac,
        separate || input.force_audio_track,
    ) {
        audios.push(track);
    }
    if let Some(mic) = input.audio_samples_mic {
        if let Some(track) = build_audio_track(
            mic,
            input.audio_channels,
            input.audio_bitrate_bps,
            video_duration,
            input.silent_aac,
            true,
        ) {
            audios.push(track);
        }
    }
    build_mp4_tracks_ref(&video, &audios)
}

/// Erzeugt einen freien Dateinamen `saintclip_JJJJMMTT_HHMMSS.mp4` (UTC).
pub fn unique_clip_path(save_dir: &Path, now: SystemTime) -> PathBuf {
    unique_path_with_prefix(save_dir, now, "saintclip")
}

/// Free file name for a long recording: `saintclip_long_YYYYMMDD_HHMMSS.mp4`.
pub fn unique_long_path(save_dir: &Path, now: SystemTime) -> PathBuf {
    unique_path_with_prefix(save_dir, now, "saintclip_long")
}

fn unique_path_with_prefix(save_dir: &Path, now: SystemTime, prefix: &str) -> PathBuf {
    let stamp = file_timestamp(now);
    let mut candidate = save_dir.join(format!("{prefix}_{stamp}.mp4"));
    let mut n = 2;
    while candidate.exists() {
        candidate = save_dir.join(format!("{prefix}_{stamp}_{n}.mp4"));
        n += 1;
    }
    candidate
}

/// Schreibt die MP4-Bytes atomar (erst `.part`, dann Umbenennen) in den Ordner.
pub fn write_clip(save_dir: &Path, bytes: &[u8], now: SystemTime) -> Result<PathBuf> {
    write_with_path(save_dir, bytes, now, unique_clip_path)
}

/// Temporary `.part` path for one clip file. The name keeps the final name and
/// adds the PID of the writing process (`saintclip_2026….mp4` becomes
/// `saintclip_2026….mp4.p1234.part`), so a later start can tell a crashed
/// writer's leftover from a file a running instance is still writing.
pub fn part_path_for(final_path: &Path) -> PathBuf {
    let name = final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    final_path.with_file_name(format!("{name}.p{}.part", std::process::id()))
}

/// Writes a long recording from spooled samples: the MP4 is streamed from the
/// spool file straight to disk, so the encoded bytes are never held in RAM.
/// Writes a `.part` file first (see `part_path_for`) and renames on success;
/// a failure leaves no file.
pub fn write_long_streaming(
    save_dir: &Path,
    now: SystemTime,
    spool: &mut fs::File,
    video: &crate::mp4::StreamVideoTrack<'_>,
    audios: &[crate::mp4::StreamAudioTrack<'_>],
) -> Result<PathBuf> {
    fs::create_dir_all(save_dir)
        .with_context(|| format!("cannot create folder {}", save_dir.display()))?;
    let final_path = unique_long_path(save_dir, now);
    let part_path = part_path_for(&final_path);
    let write_result = (|| -> Result<()> {
        let file = fs::File::create(&part_path)
            .with_context(|| format!("cannot create file {}", part_path.display()))?;
        let mut f = std::io::BufWriter::with_capacity(1024 * 1024, file);
        crate::mp4::write_mp4_tracks_streaming(&mut f, spool, video, audios)?;
        f.flush()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e).with_context(|| format!("renaming to {} failed", final_path.display()));
    }
    Ok(final_path)
}

fn write_with_path(
    save_dir: &Path,
    bytes: &[u8],
    now: SystemTime,
    pick: fn(&Path, SystemTime) -> PathBuf,
) -> Result<PathBuf> {
    fs::create_dir_all(save_dir)
        .with_context(|| format!("cannot create folder {}", save_dir.display()))?;
    let final_path = pick(save_dir, now);
    let part_path = part_path_for(&final_path);
    {
        let mut f = fs::File::create(&part_path)
            .with_context(|| format!("cannot create file {}", part_path.display()))?;
        f.write_all(bytes)?;
        f.flush()?;
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e).with_context(|| format!("renaming to {} failed", final_path.display()));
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
            audio_system_peak: 0.0,
            audio_mic_peak: 0.0,
            black: false,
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
            audio_samples_mic: None,
            audio_bitrate_bps: 160_000,
            audio_channels: 2,
            silent_aac: None,
            force_audio_track: false,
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
        let long = unique_long_path(&dir, now);
        assert!(long.to_string_lossy().contains("saintclip_long_"));
        let written = write_clip(&dir, b"abc", now).unwrap();
        assert!(written.exists());
        assert_eq!(fs::read(&written).unwrap(), b"abc");
        assert!(!part_path_for(&written).exists());
        assert!(part_path_for(&written).to_string_lossy().ends_with(&format!(".mp4.p{}.part", std::process::id())));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlong_audio_track_is_cut_to_video_length() {
        // 30 frames at 30 fps = 1.0 s video; 60 AAC frames (1.28 s) exist.
        let video: Vec<EncodedSample> = (0..30)
            .map(|i| s(i * 333_333, vec![0, 0, 0, 2, if i == 0 { 0x65 } else { 0x41 }, i as u8], i == 0))
            .collect();
        let audio: Vec<EncodedSample> = (0..60)
            .map(|i| s(i * 213_333, vec![0x21, i as u8, 0x10], true))
            .collect();
        let silent = vec![0x21, 0x10, 0x04];
        let bytes = assemble_clip(&ClipInput {
            width: 320,
            height: 180,
            fps: 30,
            sps: &[0x67, 0x42, 0x00, 0x1E],
            pps: &[0x68, 0xCE, 0x3C, 0x80],
            video_samples: &video,
            audio_samples: Some(&audio),
            audio_samples_mic: None,
            audio_bitrate_bps: 160_000,
            audio_channels: 2,
            silent_aac: Some(&silent),
            force_audio_track: false,
        })
        .unwrap();
        let counts = stsz_counts(&bytes);
        assert_eq!(counts[0], 30);
        assert_eq!(counts[1], 47, "audio must not be longer than the video");
    }

    #[test]
    fn separate_tracks_are_both_written_and_padded_with_silence() {
        let video: Vec<EncodedSample> = (0..30)
            .map(|i| s(i * 333_333, vec![0, 0, 0, 2, if i == 0 { 0x65 } else { 0x41 }, i as u8], i == 0))
            .collect();
        let game: Vec<EncodedSample> = (0..5)
            .map(|i| s(i * 213_333, vec![0x21, i as u8, 0x10], true))
            .collect();
        let silent = vec![0x21, 0x10, 0x04];
        let bytes = assemble_clip(&ClipInput {
            width: 320,
            height: 180,
            fps: 30,
            sps: &[0x67, 0x42, 0x00, 0x1E],
            pps: &[0x68, 0xCE, 0x3C, 0x80],
            video_samples: &video,
            audio_samples: Some(&game),
            audio_samples_mic: Some(&[]),
            audio_bitrate_bps: 160_000,
            audio_channels: 2,
            silent_aac: Some(&silent),
            force_audio_track: false,
        })
        .unwrap();
        // Video track + two audio tracks, even when the microphone track had
        // no encoded samples at all (built as silence).
        assert_eq!(bytes.windows(4).filter(|w| *w == b"mp4a").count(), 2);
        assert_eq!(bytes.windows(4).filter(|w| *w == b"trak").count(), 3);
    }

    #[test]
    fn short_audio_track_is_padded_to_full_video_length() {
        // 30 frames at 30 fps = 1.0 s video; only 10 AAC frames (0.21 s) exist.
        let video: Vec<EncodedSample> = (0..30)
            .map(|i| s(i * 333_333, vec![0, 0, 0, 2, if i == 0 { 0x65 } else { 0x41 }, i as u8], i == 0))
            .collect();
        let audio: Vec<EncodedSample> = (0..10)
            .map(|i| s(i * 213_333, vec![0x21, i as u8, 0x10], true))
            .collect();
        let silent = vec![0x21, 0x10, 0x04];
        let bytes = assemble_clip(&ClipInput {
            width: 320,
            height: 180,
            fps: 30,
            sps: &[0x67, 0x42, 0x00, 0x1E],
            pps: &[0x68, 0xCE, 0x3C, 0x80],
            video_samples: &video,
            audio_samples: Some(&audio),
            audio_samples_mic: None,
            audio_bitrate_bps: 160_000,
            audio_channels: 2,
            silent_aac: Some(&silent),
            force_audio_track: false,
        })
        .unwrap();
        let counts = stsz_counts(&bytes);
        // Track 1 = video (30 frames), track 2 = audio: 10 real + silent pad
        // frames up to ceil(1.0 * 48000 / 1024) = 47 samples.
        assert_eq!(counts.len(), 2, "video + audio track");
        assert_eq!(counts[0], 30);
        assert_eq!(counts[1], 47);
        // A completely empty track is built as silence when forced.
        let forced = assemble_clip(&ClipInput {
            width: 320,
            height: 180,
            fps: 30,
            sps: &[0x67, 0x42, 0x00, 0x1E],
            pps: &[0x68, 0xCE, 0x3C, 0x80],
            video_samples: &video,
            audio_samples: None,
            audio_samples_mic: None,
            audio_bitrate_bps: 160_000,
            audio_channels: 2,
            silent_aac: Some(&silent),
            force_audio_track: true,
        })
        .unwrap();
        assert_eq!(bytes.windows(4).filter(|w| *w == b"mp4a").count(), 1);
        let counts2 = stsz_counts(&forced);
        assert_eq!(counts2.len(), 2, "forced silent track must exist");
        assert_eq!(counts2[1], 47);
    }

    fn stsz_counts(bytes: &[u8]) -> Vec<u32> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i + 16 <= bytes.len() {
            if &bytes[i..i + 4] == b"stsz" {
                out.push(u32::from_be_bytes([
                    bytes[i + 12],
                    bytes[i + 13],
                    bytes[i + 14],
                    bytes[i + 15],
                ]));
                i += 4;
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn frame_count_math() {
        assert_eq!(audio_frame_count(1.0), 47); // 48000/1024 = 46.875 -> 47
        assert_eq!(audio_frame_count(20.0), 938);
    }
}
