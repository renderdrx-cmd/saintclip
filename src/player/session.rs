//! Datei oeffnen (Hardware- mit Software-Fallback) und Player-Thread.

use super::audio::{load_all_audio, PcmInfo};
use super::frame::read_video_frame;
use super::mf_reader::{create_video_reader, video_dimensions, ReaderKeep};
use super::prelude::*;
use super::types::{Cmd, Shared};
use super::volume::VolumeState;
use super::wave::WaveOut;
use super::worker::Worker;
use super::PlayerFrame;

/// Eine geoeffnete Datei: Videoreader, Groesse, Dauer, Ton und erstes Bild.
pub(super) struct Session {
    pub(super) reader: IMFSourceReader,
    pub(super) keep: ReaderKeep,
    pub(super) vw: u32,
    pub(super) vh: u32,
    pub(super) duration: f64,
    pub(super) pcms: Vec<PcmInfo>,
    pub(super) hw: bool,
    pub(super) first: Option<PlayerFrame>,
}

/// Oeffnet die Datei komplett (Video, Dauer, Ton, erstes Bild). Jeder Fehler
/// hier fuehrt im Aufrufer zum Software-Fallback.
pub(super) unsafe fn open_session(path: &Path, with_d3d: bool) -> Result<Session> {
    let (reader, hw, keep) = create_video_reader(path, with_d3d)?;
    let (vw, vh) = video_dimensions(&reader)
        .with_context(|| format!("read frame size (with_d3d={with_d3d})"))?;
    let duration = match reader.GetPresentationAttribute(u32::MAX, &MF_PD_DURATION) {
        Ok(pv) => {
            let raw = *pv.as_raw();
            let v = raw.Anonymous.Anonymous.Anonymous.uhVal;
            v as f64 / 10_000_000.0
        }
        Err(_) => 0.0,
    };
    let pcms = load_all_audio(path);
    let first = match read_video_frame(&reader, vw, vh)
        .with_context(|| format!("read first frame (with_d3d={with_d3d})"))?
    {
        Some((_, bgra)) => Some(PlayerFrame {
            seq: 0,
            width: vw,
            height: vh,
            bgra,
        }),
        None => None,
    };
    Ok(Session {
        reader,
        keep,
        vw,
        vh,
        duration,
        pcms,
        hw,
        first,
    })
}

/// Opens one part, trying hardware decode first and falling back to software.
pub(super) unsafe fn open_best(path: &Path, prefer_hw: bool) -> Result<Session> {
    if prefer_hw {
        match open_session(path, true) {
            Ok(s) => Ok(s),
            Err(e) => {
                log::warn(&format!(
                    "Player: hardware decode not available ({e:#}); falling back to software."
                ));
                open_session(path, false)
            }
        }
    } else {
        open_session(path, false)
    }
}

pub fn worker_main(
    paths: Vec<PathBuf>,
    notify: HWND,
    muted: bool,
    shared: Arc<Mutex<Shared>>,
    rx: Receiver<Cmd>,
    init_tx: Sender<Result<(f64, bool, bool, u32, u32, Option<PlayerFrame>, u8)>>,
) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
        let _ = init_tx.send(Err(anyhow!("Media Foundation could not be started: {e}")));
        return;
    }

    let first_path = paths
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("clip.mp4"));
    // Erst Hardware-Decode versuchen; jeder Fehler faellt sauber auf
    // Software-Decode zurueck statt abzubrechen.
    let opened = unsafe { open_best(&first_path, true) };

    let Session {
        reader,
        keep,
        vw,
        vh,
        duration: first_duration,
        pcms,
        hw,
        first,
    } = match opened {
        Ok(v) => v,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            unsafe {
                let _ = MFShutdown();
                windows::Win32::System::Com::CoUninitialize();
            }
            return;
        }
    };

    let first_pcm = pcms.first().filter(|p| p.has_signal);
    let wave = match first_pcm {
        Some(p) => match unsafe { WaveOut::new(p) } {
            Ok(w) => Some(w),
            Err(e) => {
                log::warn(&format!("Player: audio not available ({e:#})."));
                None
            }
        },
        None => None,
    };
    let has_audio = first_pcm.is_some() && wave.is_some();
    let audio_track_count = pcms.len().min(u8::MAX as usize) as u8;

    // Duration per part for the continuous session timeline. Long recording
    // segments are MP4; the first part falls back to the Media Foundation
    // duration when the fast MP4 header read returns nothing.
    let mut part_durations: Vec<f64> = paths
        .iter()
        .map(|p| crate::gallery::mp4_duration_secs(p).unwrap_or(0.0))
        .collect();
    if part_durations.first().copied().unwrap_or(0.0) <= 0.0 {
        if let Some(d) = part_durations.first_mut() {
            *d = first_duration;
        }
    }
    let mut part_offsets = Vec::with_capacity(paths.len());
    let mut total_duration = 0.0;
    for d in &part_durations {
        part_offsets.push(total_duration);
        total_duration += d.max(0.0);
    }
    if total_duration <= 0.0 {
        total_duration = first_duration;
    }
    let current_part_duration = part_durations.first().copied().unwrap_or(first_duration).max(0.0);
    let mut worker = Worker {
        paths,
        part_index: 0,
        part_offsets,
        session_offset: 0.0,
        current_part_duration: if current_part_duration > 0.0 {
            current_part_duration
        } else {
            first_duration
        },
        reader,
        _keep: keep,
        vw,
        vh,
        notify,
        shared,
        pcms,
        audio_track: 0,
        wave: if has_audio { wave } else { None },
        duration: total_duration,
        playing: false,
        volume: VolumeState::from_muted(muted),
        finished: false,
        pos_at_clock: 0.0,
        clock_start: None,
        origin_pts: 0,
        hw_decode: hw,
    };
    worker.sync_shared();
    if init_tx
        .send(Ok((total_duration, has_audio, hw, vw, vh, first, audio_track_count)))
        .is_err()
    {
        unsafe {
            let _ = MFShutdown();
            windows::Win32::System::Com::CoUninitialize();
        }
        return;
    }

    worker.run(rx);

    // Alles freigeben: Wellenausgabe, Decoder, Pipeline.
    drop(worker);
    log::info("Player: playback closed, decoder and resources released.");
    unsafe {
        let _ = MFShutdown();
        windows::Win32::System::Com::CoUninitialize();
    }
}

