//! Hardware-/Software-Encoding ueber Media Foundation Transforms (MFTs).
//!
//! Video: H.264 (NV12-Eingang). Zuerst werden Hardware-MFTs (NVENC/AMF/QSV)
//! probiert. Hardware-MFTs sind laut Media Foundation immer asynchron und
//! werden hier eventbasiert angesteuert. Schlaegt die Initialisierung fehl
//! oder faellt ein Encoder zur Laufzeit aus, wird der naechste Kandidat und
//! zuletzt der Software-H.264-Encoder (Microsoft H264 Video Encoder MFT)
//! benutzt.
//!
//! Audio: AAC-LC (Microsoft AAC Audio Encoder MFT), Eingang PCM 16 Bit,
//! 48 kHz, Stereo, 1024 Samples pro Paket.

use crate::buffer::EncodedSample;
use crate::engine::EngineEvent;
use crate::log;
use crate::mp4::{annexb_to_avcc, parse_parameter_sets, AvccPacket};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::{Interface, VARIANT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};

const AAC_FRAME_SAMPLES: usize = 1024;
const AAC_SAMPLE_RATE: u32 = 48_000;
const AAC_CHANNELS: u16 = 2;
const AAC_FRAME_DURATION_100NS: i64 = 213_333;

/// Media-Foundation-Sample, das sicher an den Encoder-Thread uebergeben werden
/// kann (MF-Samples sind freethreaded/agile Objekte).
pub struct VideoSample(pub IMFSample);
unsafe impl Send for VideoSample {}

/// Rohbild vom Capture-Thread: NV12, volle Frames ohne Padding, bereits in
/// einem MF-Sample mit Systemspeicher-Puffer (kein zusaetzliches Kopieren im
/// Encoder-Thread). Wiederholte Frames teilen sich denselben Puffer.
pub struct RawVideoFrame {
    pub pts: i64,
    /// Gemessene Dauer seit dem vorherigen Frame (100 ns), aus der QPC-Uhr.
    pub duration: i64,
    pub sample: VideoSample,
}

/// Rohaudio vom Mixer: PCM 16 Bit, Stereo, 48 kHz.
pub struct RawAudioBlock {
    pub pts: i64,
    pub pcm: Vec<i16>,
}

#[derive(Debug, Clone)]
pub struct VideoParams {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub gop_frames: u32,
    pub encoder: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcConfig {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

#[derive(Clone)]
struct MftCandidate {
    name: String,
    activate: IMFActivate,
    hardware: bool,
}

impl std::fmt::Debug for MftCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, if self.hardware { "Hardware" } else { "Software" })
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn activate_name(activate: &IMFActivate, fallback: &str) -> String {
    let Ok(attrs) = activate.cast::<IMFAttributes>() else {
        return fallback.to_string();
    };
    let Ok(len) = (unsafe { attrs.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }) else {
        return fallback.to_string();
    };
    let mut buf = vec![0u16; len as usize + 1];
    let mut actual = 0u32;
    if unsafe { attrs.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, Some(&mut actual)) }.is_ok() {
        let name = wide_to_string(&buf[..(actual as usize).min(buf.len())]);
        if !name.trim().is_empty() {
            return name;
        }
    }
    fallback.to_string()
}

unsafe fn enumerate_mfts(
    category: windows::core::GUID,
    flags: MFT_ENUM_FLAG,
    input: &MFT_REGISTER_TYPE_INFO,
    output: &MFT_REGISTER_TYPE_INFO,
) -> Vec<IMFActivate> {
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    let res = MFTEnumEx(
        category,
        flags,
        Some(input as *const _),
        Some(output as *const _),
        &mut ptr,
        &mut count,
    );
    if res.is_err() || ptr.is_null() || count == 0 {
        if !ptr.is_null() {
            CoTaskMemFree(Some(ptr as *const c_void));
        }
        return Vec::new();
    }
    let slice = std::slice::from_raw_parts(ptr, count as usize);
    let out: Vec<IMFActivate> = slice.iter().filter_map(|o| o.clone()).collect();
    CoTaskMemFree(Some(ptr as *const c_void));
    out
}

/// Namen aller gefundenen H.264-Encoder-MFTs (Name, ist Hardware). Fuer die
/// automatische Einrichtung und Diagnose.
pub fn available_video_encoders(pref: &str) -> Vec<(String, bool)> {
    enumerate_video_candidates(pref)
        .into_iter()
        .map(|c| (c.name, c.hardware))
        .collect()
}

fn vendor_matches(name: &str, vendor: &str) -> bool {
    let n = name.to_ascii_lowercase();
    match vendor {
        "nvidia" => n.contains("nvidia") || n.contains("nvenc") || n.contains("geforce"),
        "amd" => n.contains("amd") || n.contains("amf") || n.contains("radeon") || n.contains("advanced micro"),
        "intel" => n.contains("intel") || n.contains("qsv") || n.contains("quick sync") || n.contains("quick_sync"),
        _ => true,
    }
}

/// Sucht Video-Encoder-MFTs. Reihenfolge: gewuenschte Hardware, dann Software.
fn enumerate_video_candidates(pref: &str) -> Vec<MftCandidate> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut out = Vec::new();

    let want_hw = pref != "software";
    let vendor = match pref {
        "nvidia" | "amd" | "intel" => pref,
        _ => "",
    };
    if want_hw {
        let hw = unsafe {
            enumerate_mfts(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                &input,
                &output,
            )
        };
        for (i, act) in hw.iter().enumerate() {
            let name = activate_name(act, &format!("Hardware-Encoder {}", i + 1));
            if vendor_matches(&name, vendor) {
                out.push(MftCandidate {
                    name,
                    activate: act.clone(),
                    hardware: true,
                });
            }
        }
    }
    let sw = unsafe {
        enumerate_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            &input,
            &output,
        )
    };
    for (i, act) in sw.iter().enumerate() {
        let name = activate_name(act, &format!("Software-Encoder {}", i + 1));
        out.push(MftCandidate {
            name,
            activate: act.clone(),
            hardware: false,
        });
    }
    // Doppelte Eintraege (gleicher Name + Art) entfernen.
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert((c.name.clone(), c.hardware)));
    out
}

fn pack_u64(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

fn codec_set_u32(api: &ICodecAPI, key: &windows::core::GUID, value: u32) {
    let v = VARIANT::from(value);
    // Manche Encoder unterstuetzen einzelne Eigenschaften nicht. Das ist ok.
    let _ = unsafe { api.SetValue(key as *const _, &v as *const _) };
}

fn codec_set_bool(api: &ICodecAPI, key: &windows::core::GUID, value: bool) {
    let v = VARIANT::from(value);
    let _ = unsafe { api.SetValue(key as *const _, &v as *const _) };
}

fn sample_to_vec(sample: &IMFSample) -> Result<Vec<u8>> {
    let buffer = unsafe { sample.ConvertToContiguousBuffer()? };
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe {
        buffer.Lock(&mut ptr, None, Some(&mut len))?;
    }
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(ptr, len as usize).to_vec() }
    };
    unsafe {
        let _ = buffer.Unlock();
    }
    Ok(data)
}

fn make_input_sample(data: &[u8], pts: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len().max(1) as u32)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut max_len: u32 = 0;
        buffer.Lock(&mut ptr, Some(&mut max_len), None)?;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        }
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(duration.max(1))?;
        Ok(sample)
    }
}

/// Ergebnis eines ProcessOutput-Aufrufs mit den Zeitstempeln des Ausgangssamples.
enum OutputStep {
    Sample {
        data: Vec<u8>,
        pts: Option<i64>,
        duration: Option<i64>,
    },
    NeedMoreInput,
    StreamChanged,
}

#[derive(Debug, Clone)]
pub struct RawEncodedVideo {
    pub pts: i64,
    pub duration: i64,
    pub avcc: AvccPacket,
}

pub struct VideoEncoder {
    label: String,
    hardware: bool,
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    is_async: bool,
    output_provided_by_mft: bool,
    output_cb_size: u32,
    need_input: u32,
    last_out_pts: Option<i64>,
    /// Eingabe-Zeitstempel als Rueckfall, falls ein MFT keinen Ausgangs-Zeitstempel setzt.
    pending_pts: VecDeque<(i64, i64)>,
    config: Option<AvcConfig>,
    config_dirty: bool,
    frame_duration: i64,
}

impl VideoEncoder {
    fn open(activate: &IMFActivate, name: &str, hardware: bool, params: &VideoParams) -> Result<Self> {
        let transform: IMFTransform = unsafe { activate.ActivateObject()? };
        let attrs = unsafe { transform.GetAttributes()? };
        let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) } != 0;
        if is_async {
            unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)? };
        }
        let events = if is_async {
            Some(transform.cast::<IMFMediaEventGenerator>()?)
        } else {
            None
        };

        // --- Ausgangstyp (H.264) ---
        let out_type = unsafe { MFCreateMediaType()? };
        unsafe {
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, params.bitrate_bps.max(100_000))?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(params.width, params.height))?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(params.fps.max(1), 1))?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        }
        unsafe { transform.SetOutputType(0, &out_type, 0) }
            .with_context(|| format!("{name}: Ausgangstyp H.264 wird nicht akzeptiert"))?;

        // --- Eingangstyp (NV12, Systemspeicher) ---
        let in_type = unsafe { MFCreateMediaType()? };
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(params.width, params.height))?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(params.fps.max(1), 1))?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
            // NV12 mit Zeilenbreite = Breite (kein Padding).
            in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, params.width)?;
            in_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        }
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .with_context(|| format!("{name}: Eingangstyp NV12 {}x{} wird nicht akzeptiert", params.width, params.height))?;

        // --- Codec-Eigenschaften (sofern unterstuetzt) ---
        if let Ok(api) = transform.cast::<ICodecAPI>() {
            codec_set_u32(&api, &CODECAPI_AVEncMPVGOPSize, params.gop_frames.max(1));
            codec_set_u32(
                &api,
                &CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_CBR.0 as u32,
            );
            codec_set_u32(&api, &CODECAPI_AVEncCommonMeanBitRate, params.bitrate_bps.max(100_000));
            codec_set_u32(
                &api,
                &CODECAPI_AVEncCommonMaxBitRate,
                params.bitrate_bps.saturating_mul(3) / 2,
            );
            codec_set_u32(&api, &CODECAPI_AVEncCommonBufferSize, params.bitrate_bps.max(100_000));
            codec_set_bool(&api, &CODECAPI_AVEncCommonLowLatency, true);
            // Keine B-Frames: niedrige Latenz und einfache Zeitstempel.
            codec_set_u32(&api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
            codec_set_u32(&api, &CODECAPI_AVEncVideoMaxNumRefFrame, 2);
            codec_set_u32(&api, &CODECAPI_AVEncH264CABACEnable, 1);
        }

        let out_info = unsafe { transform.GetOutputStreamInfo(0)? };
        let flags: u32 = out_info.dwFlags;
        let output_provided_by_mft = flags
            & ((MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32)
            != 0;

        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }

        let frame_duration = 10_000_000 / params.fps.max(1) as i64;
        let mut enc = Self {
            label: name.to_string(),
            hardware,
            transform,
            events,
            is_async,
            output_provided_by_mft,
            output_cb_size: out_info.cbSize,
            need_input: 0,
            last_out_pts: None,
            pending_pts: VecDeque::new(),
            config: None,
            config_dirty: false,
            frame_duration,
        };
        enc.refresh_sequence_header();
        Ok(enc)
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn is_hardware(&self) -> bool {
        self.hardware
    }

    fn refresh_sequence_header(&mut self) {
        let Ok(current) = (unsafe { self.transform.GetOutputCurrentType(0) }) else {
            return;
        };
        let Ok(size) = (unsafe { current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) }) else {
            return;
        };
        if size == 0 || size > 4096 {
            return;
        }
        let mut blob = vec![0u8; size as usize];
        if unsafe { current.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None) }.is_err() {
            return;
        }
        let (sps, pps) = parse_parameter_sets(&blob);
        if let (Some(sps), Some(pps)) = (sps, pps) {
            self.set_config(AvcConfig { sps, pps });
        }
    }

    fn set_config(&mut self, cfg: AvcConfig) {
        if self.config.as_ref() != Some(&cfg) {
            self.config = Some(cfg);
            self.config_dirty = true;
        }
    }

    /// Neue SPS/PPS seit dem letzten Aufruf (fuer den Muxer).
    pub fn take_config(&mut self) -> Option<AvcConfig> {
        if self.config_dirty {
            self.config_dirty = false;
            self.config.clone()
        } else {
            None
        }
    }

    fn renegotiate_output(&mut self) -> Result<()> {
        let mut last_err = None;
        for i in 0..8 {
            match unsafe { self.transform.GetOutputAvailableType(0, i) } {
                Ok(t) => match unsafe { self.transform.SetOutputType(0, &t, 0) } {
                    Ok(()) => {
                        self.refresh_sequence_header();
                        return Ok(());
                    }
                    Err(e) => last_err = Some(e),
                },
                Err(_) => break,
            }
        }
        Err(match last_err {
            Some(e) => anyhow!("Ausgangstyp konnte nach Stream-Aenderung nicht gesetzt werden: {e}"),
            None => anyhow!("kein Ausgangstyp nach Stream-Aenderung verfuegbar"),
        })
    }

    fn process_one_output(&mut self) -> Result<OutputStep> {
        let owned_sample = if self.output_provided_by_mft {
            None
        } else {
            let size = self.output_cb_size.max(1024 * 1024);
            let buffer = unsafe { MFCreateMemoryBuffer(size)? };
            let sample = unsafe { MFCreateSample()? };
            unsafe { sample.AddBuffer(&buffer)? };
            Some(sample)
        };

        let mut data_buffer = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(owned_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        };
        let mut status: u32 = 0;
        let hr = unsafe {
            self.transform
                .ProcessOutput(0, std::slice::from_mut(&mut data_buffer), &mut status)
        };

        // Samples/Events immer freigeben, egal ob Erfolg oder Fehler.
        let out_sample = unsafe { ManuallyDrop::take(&mut data_buffer.pSample) };
        let out_events = unsafe { ManuallyDrop::take(&mut data_buffer.pEvents) };
        drop(out_events);

        match hr {
            Ok(()) => {
                let sample = out_sample.ok_or_else(|| anyhow!("Encoder lieferte kein Ausgangssample"))?;
                let pts = unsafe { sample.GetSampleTime() }.ok();
                let duration = unsafe { sample.GetSampleDuration() }.ok();
                let data = sample_to_vec(&sample)?;
                Ok(OutputStep::Sample { data, pts, duration })
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(OutputStep::NeedMoreInput),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(OutputStep::StreamChanged),
            Err(e) => Err(anyhow!("ProcessOutput fehlgeschlagen: {e}")),
        }
    }

    /// Verarbeitet ein Ausgangssample: AVCC normalisieren, Keyframe erkennen,
    /// SPS/PPS aus dem Bitstrom uebernehmen (falls kein Sequence-Header da war).
    fn handle_output_data(
        &mut self,
        data: Vec<u8>,
        pts: Option<i64>,
        duration: Option<i64>,
        outputs: &mut Vec<RawEncodedVideo>,
    ) -> Result<()> {
        let fallback = self.pending_pts.pop_front();
        if data.is_empty() {
            return Ok(());
        }
        // Zeitstempel kommen aus dem Ausgangssample des Encoders (QPC-Basis).
        // Falls der MFT keinen setzt, gilt der zugehoerige Eingabe-Zeitstempel.
        let pts = match (pts.or_else(|| fallback.map(|(p, _)| p)), self.last_out_pts) {
            (Some(p), Some(last)) if p <= last => last + 1,
            (Some(p), _) => p,
            (None, Some(last)) => last + self.frame_duration,
            (None, None) => 0,
        };
        let duration = duration
            .filter(|d| *d > 0)
            .or_else(|| fallback.map(|(_, d)| d))
            .unwrap_or(self.frame_duration)
            .max(1);
        self.last_out_pts = Some(pts);
        let avcc = annexb_to_avcc(&data)?;
        if avcc.sps.is_some() || avcc.pps.is_some() {
            let sps = avcc.sps.clone().or_else(|| self.config.as_ref().map(|c| c.sps.clone()));
            let pps = avcc.pps.clone().or_else(|| self.config.as_ref().map(|c| c.pps.clone()));
            if let (Some(sps), Some(pps)) = (sps, pps) {
                self.set_config(AvcConfig { sps, pps });
            }
        }
        if !avcc.data.is_empty() {
            outputs.push(RawEncodedVideo { pts, duration, avcc });
        }
        Ok(())
    }

    /// Fragt alle anstehenden MFT-Events ab (nur asynchron).
    fn poll_events(&mut self, outputs: &mut Vec<RawEncodedVideo>) -> Result<usize> {
        let mut handled = 0usize;
        for _ in 0..64 {
            let Some(events) = self.events.as_ref() else {
                break;
            };
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => ev,
                Err(e)
                    if e.code() == MF_E_NO_EVENTS_AVAILABLE || e.code() == MF_E_SHUTDOWN =>
                {
                    break
                }
                Err(e) => return Err(anyhow!("MFT-Event konnte nicht gelesen werden: {e}")),
            };
            let ev_type = unsafe { event.GetType()? };
            let ev_status = unsafe { event.GetStatus()? };
            if ev_status.is_err() {
                return Err(anyhow!("MFT meldet Fehler im Event: {}", ev_status.message()));
            }
            handled += 1;

            if ev_type == METransformNeedInput.0 as u32 {
                self.need_input = self.need_input.saturating_add(1);
            } else if ev_type == METransformHaveOutput.0 as u32 {
                match self.process_one_output()? {
                    OutputStep::Sample { data, pts, duration } => {
                        self.handle_output_data(data, pts, duration, outputs)?
                    }
                    OutputStep::NeedMoreInput => {}
                    OutputStep::StreamChanged => {
                        self.renegotiate_output()?;
                    }
                }
            } else if ev_type == MEError.0 as u32 {
                return Err(anyhow!("MFT meldet MEError"));
            }
        }
        Ok(handled)
    }

    fn submit(&mut self, frame: RawVideoFrame) -> Result<()> {
        let duration = frame.duration.max(1);
        unsafe {
            frame.sample.0.SetSampleTime(frame.pts)?;
            frame.sample.0.SetSampleDuration(duration)?;
        }
        if let Err(e) = unsafe { self.transform.ProcessInput(0, &frame.sample.0, 0) } {
            return Err(anyhow!("ProcessInput fehlgeschlagen: {e}"));
        }
        self.pending_pts.push_back((frame.pts, duration));
        Ok(())
    }

    /// Synchroner MFT (Software): ein Frame hinein, alle verfuegbaren Ausgaben heraus.
    fn feed_sync(&mut self, frame: RawVideoFrame, outputs: &mut Vec<RawEncodedVideo>) -> Result<()> {
        self.submit(frame)?;
        loop {
            match self.process_one_output()? {
                OutputStep::Sample { data, pts, duration } => {
                    // Software-Encoder liefern ggf. zuerst einen Stream-Wechsel.
                    self.handle_output_data(data, pts, duration, outputs)?;
                }
                OutputStep::NeedMoreInput => break,
                OutputStep::StreamChanged => {
                    self.renegotiate_output()?;
                    continue;
                }
            }
        }
        Ok(())
    }

    /// Asynchroner MFT (Hardware): Events abarbeiten, freie Eingabe-Slots fuellen.
    fn poll_async(
        &mut self,
        pending: &mut VecDeque<RawVideoFrame>,
        outputs: &mut Vec<RawEncodedVideo>,
    ) -> Result<()> {
        self.poll_events(outputs)?;
        while self.need_input > 0 {
            let Some(frame) = pending.pop_front() else {
                break;
            };
            self.submit(frame)?;
            self.need_input -= 1;
        }
        // Durch ProcessInput ausgeloeste Events (HaveOutput) gleich mitnehmen.
        self.poll_events(outputs)?;
        Ok(())
    }

    fn shutdown(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Video-Worker
// ---------------------------------------------------------------------------

/// Startet den Video-Encoder-Thread. `rx` liefert Rohframes vom Capture-Thread.
pub fn spawn_video_worker(
    params: VideoParams,
    rx: Receiver<RawVideoFrame>,
    events: Sender<EngineEvent>,
    generation: u32,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("saintclip-video-enc".into())
        .spawn(move || video_worker_main(params, rx, events, generation))
        .expect("Video-Encoder-Thread konnte nicht gestartet werden")
}

fn video_worker_main(
    params: VideoParams,
    rx: Receiver<RawVideoFrame>,
    events: Sender<EngineEvent>,
    generation: u32,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let candidates = enumerate_video_candidates(&params.encoder);
    if candidates.is_empty() {
        let _ = events.send(EngineEvent::VideoFatal {
            generation,
            message: "Kein H.264-Encoder (Media Foundation) gefunden.".into(),
        });
        return;
    }
    log::info(&format!(
        "Video-Encoder-Kandidaten ({}): {}",
        params.encoder,
        candidates
            .iter()
            .map(|c| format!("{} [{}]", c.name, if c.hardware { "HW" } else { "SW" }))
            .collect::<Vec<_>>()
            .join(", ")
    ));

    let mut next_idx = 0usize;
    let mut active: Option<VideoEncoder> = None;
    let mut last_error = String::new();

    while next_idx < candidates.len() {
        let cand = &candidates[next_idx];
        next_idx += 1;
        match VideoEncoder::open(&cand.activate, &cand.name, cand.hardware, &params) {
            Ok(enc) => {
                log::info(&format!(
                    "Video-Encoder aktiv: {} [{}], {}x{} @ {} fps, {} kbit/s",
                    enc.label(),
                    if enc.is_hardware() { "Hardware" } else { "Software" },
                    params.width,
                    params.height,
                    params.fps,
                    params.bitrate_bps / 1000
                ));
                active = Some(enc);
                break;
            }
            Err(e) => {
                last_error = format!("{}: {e:#}", cand.name);
                log::warn(&format!("Video-Encoder nicht nutzbar: {last_error}"));
            }
        }
    }

    let Some(mut enc) = active else {
        let _ = events.send(EngineEvent::VideoFatal {
            generation,
            message: format!("Kein Video-Encoder startbar. Letzter Fehler: {last_error}"),
        });
        return;
    };

    let mut have_config;
    {
        let cfg = enc.take_config();
        have_config = cfg.is_some() || enc.config.is_some();
        let _ = events.send(EngineEvent::VideoReady {
            generation,
            label: format!(
                "{} ({})",
                enc.label(),
                if enc.is_hardware() { "Hardware" } else { "Software" }
            ),
            config: cfg,
            reset: false,
        });
    }

    let frame_min_gap = (enc.frame_duration * 9 / 10).max(1);
    let mut last_accepted_pts: Option<i64> = None;
    let mut pending: VecDeque<RawVideoFrame> = VecDeque::new();
    let mut outputs: Vec<RawEncodedVideo> = Vec::new();
    let mut consecutive_errors = 0u32;
    let mut warned_missing_config = false;

    'outer: loop {
        // --- Frames annehmen (gedrosselt auf Ziel-FPS, max. 8 in der Warteschlange) ---
        match rx.recv_timeout(Duration::from_millis(2)) {
            Ok(frame) => {
                let accept = last_accepted_pts
                    .map(|lp| frame.pts.saturating_sub(lp) >= frame_min_gap)
                    .unwrap_or(true);
                if accept && pending.len() < 4 {
                    last_accepted_pts = Some(frame.pts);
                    pending.push_back(frame);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break 'outer,
        }
        // Weitere Frames ohne Warten nachnehmen, solange Platz ist.
        while pending.len() < 4 {
            match rx.try_recv() {
                Ok(frame) => {
                    let accept = last_accepted_pts
                        .map(|lp| frame.pts.saturating_sub(lp) >= frame_min_gap)
                        .unwrap_or(true);
                    if accept {
                        last_accepted_pts = Some(frame.pts);
                        pending.push_back(frame);
                    }
                }
                Err(_) => break,
            }
        }

        // --- Encoder fuettern ---
        outputs.clear();
        let result = if enc.is_async {
            enc.poll_async(&mut pending, &mut outputs)
        } else {
            let mut r = Ok(());
            while let Some(frame) = pending.pop_front() {
                if let Err(e) = enc.feed_sync(frame, &mut outputs) {
                    r = Err(e);
                    break;
                }
            }
            r
        };

        if let Err(e) = result {
            consecutive_errors += 1;
            log::warn(&format!(
                "Video-Encoder {} meldet Fehler (#{consecutive_errors}): {e:#}",
                enc.label()
            ));

            // Neustart mit dem naechsten Kandidaten (i. d. R. Software-Fallback).
            enc.shutdown();
            outputs.clear();
            pending.clear();
            last_accepted_pts = None;

            let mut reopened: Option<VideoEncoder> = None;
            while next_idx < candidates.len() {
                let cand = &candidates[next_idx];
                next_idx += 1;
                match VideoEncoder::open(&cand.activate, &cand.name, cand.hardware, &params) {
                    Ok(new_enc) => {
                        log::info(&format!(
                            "Video-Encoder gewechselt auf: {} [{}]",
                            new_enc.label(),
                            if new_enc.is_hardware() { "Hardware" } else { "Software" }
                        ));
                        reopened = Some(new_enc);
                        break;
                    }
                    Err(open_err) => {
                        last_error = format!("{}: {open_err:#}", cand.name);
                        log::warn(&format!("Video-Encoder nicht nutzbar: {last_error}"));
                    }
                }
            }

            match reopened {
                Some(new_enc) => {
                    enc = new_enc;
                    consecutive_errors = 0;
                    let cfg = enc.take_config();
                    have_config = cfg.is_some() || enc.config.is_some();
                    let _ = events.send(EngineEvent::VideoReady {
                        generation,
                        label: format!(
                            "{} ({})",
                            enc.label(),
                            if enc.is_hardware() { "Hardware" } else { "Software" }
                        ),
                        config: cfg,
                        reset: true,
                    });
                    continue 'outer;
                }
                None => {
                    let _ = events.send(EngineEvent::VideoFatal {
                        generation,
                        message: format!(
                            "Video-Encoder ausgefallen und kein Fallback startbar: {last_error}"
                        ),
                    });
                    break 'outer;
                }
            }
        }

        // Config-Aenderungen (SPS/PPS) vor den Paketen melden.
        if let Some(cfg) = enc.take_config() {
            have_config = true;
            let _ = events.send(EngineEvent::VideoReady {
                generation,
                label: format!(
                    "{} ({})",
                    enc.label(),
                    if enc.is_hardware() { "Hardware" } else { "Software" }
                ),
                config: Some(cfg),
                reset: false,
            });
        }
        if have_config {
            for pkt in outputs.drain(..) {
                if pkt.avcc.data.is_empty() {
                    continue;
                }
                // Ohne Keyframe-Kennzeichnung aus dem Bitstrom notfalls IDR erzwingen?
                // Nein: Keyframe = NAL-Typ 5, das ist zuverlaessig.
                let sample = EncodedSample {
                    pts: pkt.pts,
                    duration: pkt.duration,
                    data: pkt.avcc.data,
                    keyframe: pkt.avcc.keyframe,
                };
                if events.send(EngineEvent::VideoPacket { generation, sample }).is_err() {
                    break 'outer;
                }
            }
        } else {
            if !outputs.is_empty() && !warned_missing_config {
                warned_missing_config = true;
                log::warn(&format!(
                    "Video-Encoder {} liefert Pakete, aber noch keine SPS/PPS (Sequenzheader). Pakete werden verworfen, bis der Header da ist.",
                    enc.label()
                ));
            }
            outputs.clear();
        }
    }

    enc.shutdown();
    log::info("Video-Encoder beendet.");
    unsafe { CoUninitialize() }
}

// ---------------------------------------------------------------------------
// AAC-Encoder
// ---------------------------------------------------------------------------

pub struct AacEncoder {
    transform: IMFTransform,
    label: String,
    bitrate_bps: u32,
    output_provided_by_mft: bool,
    output_cb_size: u32,
    pending_pts: VecDeque<(i64, i64)>,
    last_out_pts: Option<i64>,
}

impl AacEncoder {
    pub fn open(bitrate_bps: u32) -> Result<Self> {
        let input_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_PCM,
        };
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_AAC,
        };
        let candidates = unsafe {
            enumerate_mfts(
                MFT_CATEGORY_AUDIO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                &input_info,
                &output_info,
            )
        };
        let mut last_err = String::from("kein AAC-Encoder-MFT gefunden");
        for (i, act) in candidates.iter().enumerate() {
            let name = activate_name(act, &format!("AAC-Encoder {}", i + 1));
            match Self::open_activate(act, &name, bitrate_bps) {
                Ok(enc) => {
                    log::info(&format!(
                        "Audio-Encoder aktiv: {name} (AAC-LC 48 kHz Stereo, {} kbit/s)",
                        enc.bitrate_bps() / 1000
                    ));
                    return Ok(enc);
                }
                Err(e) => {
                    last_err = format!("{name}: {e:#}");
                    log::warn(&format!("AAC-Encoder nicht nutzbar: {last_err}"));
                }
            }
        }
        bail!("{last_err}")
    }

    fn build_output_type(rate: u32, channels: u16, bitrate_bps: u32) -> Result<IMFMediaType> {
        let out_type = unsafe { MFCreateMediaType()? };
        unsafe {
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
            out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
            out_type.SetUINT32(&MF_MT_AUDIO_CHANNEL_MASK, 0x3)?; // FL | FR
            // Der Microsoft-AAC-Encoder verlangt AVG_BYTES_PER_SECOND (Bytes/s),
            // nicht AvgBitrate. Fehlt das Attribut, kommt 0xC00D36E6.
            out_type.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                ((bitrate_bps as u64 + 7) / 8).max(1) as u32,
            )?;
            out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // 0 = roher AAC-Frame (kein ADTS)
            out_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?; // AAC-LC
        }
        Ok(out_type)
    }

    fn open_activate(activate: &IMFActivate, name: &str, bitrate_bps: u32) -> Result<Self> {
        let transform: IMFTransform = unsafe { activate.ActivateObject()? };
        let bitrate_bps = bitrate_bps.clamp(96_000, 256_000);

        // 1. PCM-Eingang zuerst setzen (16 Bit, 48 kHz, Stereo).
        let in_type = unsafe { MFCreateMediaType()? };
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_SAMPLE_RATE)?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AAC_CHANNELS as u32)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            in_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_SAMPLE_RATE * 4)?;
            in_type.SetUINT32(&MF_MT_AUDIO_CHANNEL_MASK, 0x3)?;
        }
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .context("PCM-Eingangstyp (16 Bit, 48 kHz, Stereo) wird nicht akzeptiert")?;

        // 2. Bevorzugten AAC-Ausgang (AAC-LC, 48 kHz, Stereo, roher Frame) testen.
        let preferred = Self::build_output_type(AAC_SAMPLE_RATE, AAC_CHANNELS, bitrate_bps)?;
        let mut accepted = false;
        let mut last_err: Option<windows::core::Error> = None;
        match unsafe { transform.SetOutputType(0, &preferred, 0) } {
            Ok(()) => accepted = true,
            Err(e) => {
                log::warn(&format!(
                    "{name}: bevorzugter AAC-Ausgangstyp ({} kbit/s) abgelehnt ({e}); versuche angebotene Typen.",
                    bitrate_bps / 1000
                ));
                last_err = Some(e);
            }
        }
        if !accepted {
            // 3. Die vom MFT angebotenen Ausgangstypen der Reihe nach probieren.
            for i in 0..64 {
                let Ok(candidate) = (unsafe { transform.GetOutputAvailableType(0, i) }) else {
                    break;
                };
                let subtype = unsafe { candidate.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
                if subtype != MFAudioFormat_AAC {
                    continue;
                }
                let rate = unsafe { candidate.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
                let ch = unsafe { candidate.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
                let payload = unsafe { candidate.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE) }.unwrap_or(0);
                // MP4 braucht rohe AAC-Frames; 48 kHz Stereo ist fest verdrahtet.
                if rate != AAC_SAMPLE_RATE || ch != AAC_CHANNELS as u32 || payload != 0 {
                    continue;
                }
                match unsafe { transform.SetOutputType(0, &candidate, 0) } {
                    Ok(()) => {
                        accepted = true;
                        log::info(&format!(
                            "{name}: angebotenen AAC-Ausgangstyp #{} uebernommen ({} Hz, {} Kan., roher AAC-Frame).",
                            i, rate, ch
                        ));
                        break;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
        }
        if !accepted {
            let detail = last_err
                .map(|e| format!("{e}"))
                .unwrap_or_else(|| "kein passender Typ angeboten".to_string());
            bail!("AAC-Ausgangstyp wird nicht akzeptiert ({detail})");
        }

        // 4. Tatsaechlich gesetzten Ausgangstyp pruefen und protokollieren.
        let current = unsafe { transform.GetOutputCurrentType(0) }
            .context("gesetzter AAC-Ausgangstyp nicht lesbar")?;
        let rate = unsafe { current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
        let ch = unsafe { current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
        let payload = unsafe { current.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE) }.unwrap_or(0);
        let bytes_per_sec = unsafe { current.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND) }.unwrap_or(0);
        if rate != AAC_SAMPLE_RATE || ch != AAC_CHANNELS as u32 {
            bail!("AAC-Encoder liefert unerwartetes Format: {rate} Hz, {ch} Kanaele");
        }
        if payload != 0 {
            bail!("AAC-Encoder liefert ADTS statt Roh-AAC (Payload-Typ {payload})");
        }
        let user_data = Self::read_user_data(&current);
        log::info(&format!(
            "{name}: AAC-Ausgang akzeptiert: {} Hz, {} Kan., {} kbit/s, Payload-Typ {}, MF_MT_USER_DATA {}",
            rate,
            ch,
            bytes_per_sec as u64 * 8 / 1000,
            payload,
            if user_data.is_empty() {
                "(leer)".to_string()
            } else {
                user_data
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        ));

        let out_info = unsafe { transform.GetOutputStreamInfo(0)? };
        let flags: u32 = out_info.dwFlags;
        let output_provided_by_mft = flags
            & ((MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32)
            != 0;

        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }

        Ok(Self {
            transform,
            label: name.to_string(),
            output_provided_by_mft,
            output_cb_size: out_info.cbSize,
            pending_pts: VecDeque::new(),
            last_out_pts: None,
            bitrate_bps,
        })
    }

    fn read_user_data(media_type: &IMFMediaType) -> Vec<u8> {
        let Ok(size) = (unsafe { media_type.GetBlobSize(&MF_MT_USER_DATA) }) else {
            return Vec::new();
        };
        if size == 0 || size > 256 {
            return Vec::new();
        }
        let mut blob = vec![0u8; size as usize];
        if unsafe { media_type.GetBlob(&MF_MT_USER_DATA, &mut blob, None) }.is_ok() {
            blob
        } else {
            Vec::new()
        }
    }

    fn process_one_output(&mut self) -> Result<OutputStep> {
        let owned_sample = if self.output_provided_by_mft {
            None
        } else {
            let size = self.output_cb_size.max(64 * 1024);
            let buffer = unsafe { MFCreateMemoryBuffer(size)? };
            let sample = unsafe { MFCreateSample()? };
            unsafe { sample.AddBuffer(&buffer)? };
            Some(sample)
        };
        let mut data_buffer = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(owned_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        };
        let mut status: u32 = 0;
        let hr = unsafe {
            self.transform
                .ProcessOutput(0, std::slice::from_mut(&mut data_buffer), &mut status)
        };
        let out_sample = unsafe { ManuallyDrop::take(&mut data_buffer.pSample) };
        let out_events = unsafe { ManuallyDrop::take(&mut data_buffer.pEvents) };
        drop(out_events);

        match hr {
            Ok(()) => {
                let sample = out_sample.ok_or_else(|| anyhow!("AAC-Encoder lieferte kein Sample"))?;
                let pts = unsafe { sample.GetSampleTime() }.ok();
                let duration = unsafe { sample.GetSampleDuration() }.ok();
                let data = sample_to_vec(&sample)?;
                Ok(OutputStep::Sample { data, pts, duration })
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(OutputStep::NeedMoreInput),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(OutputStep::StreamChanged),
            Err(e) => Err(anyhow!("AAC ProcessOutput fehlgeschlagen: {e}")),
        }
    }

    fn drain_outputs(&mut self, out: &mut Vec<(i64, Vec<u8>)>) -> Result<()> {
        loop {
            match self.process_one_output()? {
                OutputStep::Sample { data, pts, duration } => {
                    let fallback = self.pending_pts.pop_front();
                    let mut p = pts.or_else(|| fallback.map(|(p, _)| p)).unwrap_or(0);
                    if let Some(last) = self.last_out_pts {
                        if p <= last {
                            p = last + AAC_FRAME_DURATION_100NS;
                        }
                    }
                    let _ = duration;
                    self.last_out_pts = Some(p);
                    if !data.is_empty() {
                        out.push((p, data));
                    }
                }
                OutputStep::NeedMoreInput => break,
                OutputStep::StreamChanged => continue,
            }
        }
        Ok(())
    }

    /// Kodiert genau 1024 Stereo-Frames (4096 Bytes PCM16). Liefert fertige AAC-Frames.
    pub fn encode(&mut self, pts: i64, pcm_le: &[u8]) -> Result<Vec<(i64, Vec<u8>)>> {
        let sample = make_input_sample(pcm_le, pts, AAC_FRAME_DURATION_100NS)?;
        if let Err(e) = unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            if e.code() == MF_E_NOTACCEPTING {
                // Encoder will erst Ausgang abholen: Ausgaenge leeren und erneut senden.
                let mut out = Vec::new();
                self.drain_outputs(&mut out)?;
                let sample = make_input_sample(pcm_le, pts, AAC_FRAME_DURATION_100NS)?;
                self.pending_pts.push_back((pts, AAC_FRAME_DURATION_100NS));
                unsafe { self.transform.ProcessInput(0, &sample, 0) }
                    .context("AAC ProcessInput fehlgeschlagen")?;
                self.drain_outputs(&mut out)?;
                return Ok(out);
            }
            return Err(anyhow!("AAC ProcessInput fehlgeschlagen: {e}"));
        }
        self.pending_pts.push_back((pts, AAC_FRAME_DURATION_100NS));
        let mut out = Vec::new();
        self.drain_outputs(&mut out)?;
        Ok(out)
    }

    fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }
}

/// Startet den Audio-Encoder-Thread. `rx` liefert PCM-Bloecke vom Mixer.
pub fn spawn_audio_worker(
    rx: Receiver<RawAudioBlock>,
    events: Sender<EngineEvent>,
    generation: u32,
    bitrate_bps: u32,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("saintclip-audio-enc".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut enc = match AacEncoder::open(bitrate_bps) {
                Ok(e) => e,
                Err(e) => {
                    let _ = events.send(EngineEvent::AudioUnavailable {
                        generation,
                        message: format!("AAC-Encoder nicht verfuegbar: {e:#}"),
                    });
                    return;
                }
            };
            let mut pcm_bytes = Vec::with_capacity(AAC_FRAME_SAMPLES * 4);
            let mut encoded_frames: u64 = 0;
            let mut logged_first = false;
            while let Ok(block) = rx.recv() {
                let expected = AAC_FRAME_SAMPLES * AAC_CHANNELS as usize;
                if block.pcm.len() != expected {
                    continue; // Mixer liefert immer exakt 1024 Frames.
                }
                pcm_bytes.clear();
                for s in &block.pcm {
                    pcm_bytes.extend_from_slice(&s.to_le_bytes());
                }
                match enc.encode(block.pts, &pcm_bytes) {
                    Ok(frames) => {
                        for (pts, data) in frames {
                            encoded_frames += 1;
                            if !logged_first {
                                logged_first = true;
                                log::info(&format!(
                                    "AAC-Encoder {} liefert erste Pakete ({} Bytes).",
                                    enc.label, data.len()
                                ));
                            }
                            let sample = EncodedSample {
                                pts,
                                duration: AAC_FRAME_DURATION_100NS,
                                data,
                                keyframe: true, // fuer Audio ohne Bedeutung
                            };
                            if events
                                .send(EngineEvent::AudioPacket { generation, sample })
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let _ = events.send(EngineEvent::AudioUnavailable {
                            generation,
                            message: format!("AAC-Encoder-Fehler: {e:#}"),
                        });
                        return;
                    }
                }
            }
            log::info(&format!(
                "Audio-Encoder {} beendet ({encoded_frames} AAC-Frames kodiert).",
                enc.label
            ));
            unsafe { CoUninitialize() }
        })
        .expect("Audio-Encoder-Thread konnte nicht gestartet werden")
}
