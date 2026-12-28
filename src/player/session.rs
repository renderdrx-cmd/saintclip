//! Datei oeffnen (Hardware- mit Software-Fallback) und Player-Thread.

use super::frame::read_video_frame;
use super::mf_reader::{create_video_reader, video_dimensions, ReaderKeep};
use super::pcm::list_audio_streams;
use super::prelude::*;
use super::types::{Cmd, Shared};
use super::volume::VolumeState;
use super::wave::{WaveOut, AUDIO_CHUNK_BYTES};
use super::worker::Worker;
use super::PlayerFrame;

/// Eine geoeffnete Datei: Videoreader, Groesse, Dauer, Audiospuren und erstes
/// Bild. Der Ton wird nicht vorab dekodiert, nur die Spuren werden gelesen.
pub(super) struct Session {
    pub(super) reader: IMFSourceReader,
    pub(super) keep: ReaderKeep,
    pub(super) vw: u32,
    pub(super) vh: u32,
    pub(super) duration: f64,
    pub(super) tracks: Vec<u32>,
    pub(super) hw: bool,
    pub(super) first: Option<PlayerFrame>,
    /// Zeiten der einzelnen Schritte (fuer die Logzeile pro Oeffnung).
    pub(super) video_ms: f64,
    pub(super) list_ms: f64,
    pub(super) first_ms: f64,
}

/// Oeffnet die Datei (Video-Reader, Dauer, Audiospuren, erstes Bild). Jeder
/// Fehler hier fuehrt im Aufrufer zum Software-Fallback.
pub(super) unsafe fn open_session(path: &Path, with_d3d: bool) -> Result<Session> {
    let t_video = Instant::now();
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
    let video_ms = t_video.elapsed().as_secs_f64() * 1000.0;
    // Nur die Audiospuren auflisten (Metadaten); dekodiert wird beim Abspielen.
    let t_list = Instant::now();
    let tracks = list_audio_streams(path);
    let list_ms = t_list.elapsed().as_secs_f64() * 1000.0;
    let t_frame = Instant::now();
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
    let first_ms = t_frame.elapsed().as_secs_f64() * 1000.0;
    Ok(Session {
        reader,
        keep,
        vw,
        vh,
        duration,
        tracks,
        hw,
        first,
        video_ms,
        list_ms,
        first_ms,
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
    let t_all = Instant::now();
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let t_startup = Instant::now();
    if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
        let _ = init_tx.send(Err(anyhow!("Media Foundation could not be started: {e}")));
        return;
    }
    let startup_ms = t_startup.elapsed().as_secs_f64() * 1000.0;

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
        tracks,
        hw,
        first,
        video_ms,
        list_ms,
        first_ms,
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

    // Duration per part for the continuous session timeline. Long recording
    // segments are MP4; the first part falls back to the Media Foundation
    // duration when the fast MP4 header read returns nothing.
    let t_parts = Instant::now();
    let mut part_durations: Vec<f64> = paths
        .iter()
        .map(|p| crate::gallery::mp4_duration_secs(p).unwrap_or(0.0))
        .collect();
    let parts_ms = t_parts.elapsed().as_secs_f64() * 1000.0;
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
    let current_part_duration = part_durations
        .first()
        .copied()
        .unwrap_or(first_duration)
        .max(0.0);
    let track_count = tracks.len();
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
        wave: None,
        path: first_path.clone(),
        tracks,
        pcm: None,
        has_signal: false,
        audio_eos: false,
        scratch: vec![0u8; AUDIO_CHUNK_BYTES],
        audio_chunks: 0,
        audio_bytes: 0,
        audio_track: 0,
        duration: total_duration,
        playing: false,
        volume: VolumeState::from_muted(muted),
        finished: false,
        pos_at_clock: 0.0,
        clock_start: None,
        origin_pts: 0,
        hw_decode: hw,
        play_wall_start: None,
        play_wall_pos: 0.0,
    };
    // Audio: nur den Reader der ersten Spur oeffnen und 0,25 s pruefen, ob
    // ueberhaupt ein Signal da ist. Kein Vorab-Dekodieren der ganzen Spur.
    let t_probe = Instant::now();
    unsafe { worker.load_track(0) };
    let probe_ms = t_probe.elapsed().as_secs_f64() * 1000.0;
    let t_wave = Instant::now();
    let wave = if worker.has_signal {
        match worker.pcm.as_ref() {
            Some(p) => match unsafe { WaveOut::new(p.channels, p.sample_rate) } {
                Ok(w) => Some(w),
                Err(e) => {
                    log::warn(&format!("Player: audio not available ({e:#})."));
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };
    worker.wave = wave;
    let wave_ms = t_wave.elapsed().as_secs_f64() * 1000.0;
    let has_audio = worker.has_audio();
    let audio_track_count = track_count.min(u8::MAX as usize) as u8;

    worker.sync_shared();
    let audio_kb = (worker
        .wave
        .as_ref()
        .map(|w| w.buffer_bytes())
        .unwrap_or(0)
        + worker.scratch.len()) as f64
        / 1024.0;
    log::info(&format!(
        "Player: open phases: MFStartup {startup_ms:.0} ms, video setup {video_ms:.0} ms, audio stream list {list_ms:.0} ms ({track_count} track(s)), first frame {first_ms:.0} ms, audio probe {probe_ms:.0} ms, waveOut {wave_ms:.0} ms, part durations {parts_ms:.0} ms, audio buffer {audio_kb:.0} KB, total {:.0} ms",
        t_all.elapsed().as_secs_f64() * 1000.0
    ));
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
    let (chunks, bytes) = (worker.audio_chunks, worker.audio_bytes);
    drop(worker);
    if chunks > 0 {
        log::info(&format!(
            "Player: audio streamed {chunks} chunk(s), {:.1} MB PCM, max. {} KB in the device at once",
            bytes as f64 / (1024.0 * 1024.0),
            288
        ));
    }
    log::info("Player: playback closed, decoder and resources released.");
    unsafe {
        let _ = MFShutdown();
        windows::Win32::System::Com::CoUninitialize();
    }
}
