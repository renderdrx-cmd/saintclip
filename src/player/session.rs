//! Datei oeffnen (Hardware- mit Software-Fallback) und Player-Thread.

use super::audio::{load_audio, PcmInfo};
use super::frame::read_video_frame;
use super::mf_reader::{create_video_reader, video_dimensions, ReaderKeep};
use super::prelude::*;
use super::types::{Cmd, Shared};
use super::wave::WaveOut;
use super::worker::Worker;
use super::PlayerFrame;

/// Eine geoeffnete Datei: Videoreader, Groesse, Dauer, Ton und erstes Bild.
struct Session {
    reader: IMFSourceReader,
    keep: ReaderKeep,
    vw: u32,
    vh: u32,
    duration: f64,
    pcm: Option<PcmInfo>,
    hw: bool,
    first: Option<PlayerFrame>,
}

/// Oeffnet die Datei komplett (Video, Dauer, Ton, erstes Bild). Jeder Fehler
/// hier fuehrt im Aufrufer zum Software-Fallback.
unsafe fn open_session(path: &Path, with_d3d: bool) -> Result<Session> {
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
    let pcm = load_audio(path);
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
        pcm,
        hw,
        first,
    })
}

pub fn worker_main(
    path: PathBuf,
    notify: HWND,
    muted: bool,
    shared: Arc<Mutex<Shared>>,
    rx: Receiver<Cmd>,
    init_tx: Sender<Result<(f64, bool, bool, u32, u32, Option<PlayerFrame>)>>,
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

    // Erst Hardware-Decode versuchen; jeder Fehler (Reader, Media-Type, erstes
    // Bild) faellt sauber auf Software-Decode zurueck statt abzubrechen.
    let opened = match unsafe { open_session(&path, true) } {
        Ok(s) => Ok(s),
        Err(e) => {
            log::warn(&format!(
                "Player: hardware decode not available ({e:#}); falling back to software."
            ));
            unsafe { open_session(&path, false) }
        }
    };

    let Session {
        reader,
        keep,
        vw,
        vh,
        duration,
        pcm,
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

    let wave = match &pcm {
        Some(p) => match unsafe { WaveOut::new(p) } {
            Ok(w) => Some(w),
            Err(e) => {
                log::warn(&format!("Player: audio not available ({e:#})."));
                None
            }
        },
        None => None,
    };
    let has_audio = pcm.as_ref().is_some_and(|p| p.has_signal) && wave.is_some();

    let mut worker = Worker {
        path,
        reader,
        _keep: keep,
        vw,
        vh,
        notify,
        shared,
        pcm: if has_audio { pcm } else { None },
        wave: if has_audio { wave } else { None },
        duration,
        playing: false,
        muted,
        finished: false,
        pos_at_clock: 0.0,
        clock_start: None,
        origin_pts: 0,
        hw_decode: hw,
    };
    worker.sync_shared();
    if init_tx
        .send(Ok((duration, has_audio, hw, vw, vh, first)))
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

