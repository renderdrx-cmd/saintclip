//! Hardware/software encoding via Media Foundation Transforms (MFTs).
//!
//! Video: H.264 (NV12 input). Hardware MFTs (NVENC/AMF/QSV) are tried first.
//! According to Media Foundation, hardware MFTs are always asynchronous and
//! are driven event-based here. If initialization fails or an encoder fails
//! at runtime, the next candidate is used and finally the software H.264
//! encoder (Microsoft H264 Video Encoder MFT).
//!
//! Audio: AAC-LC (Microsoft AAC Audio Encoder MFT), input PCM 16 bit,
//! 48 kHz, mono or stereo, 1024 samples per packet.

use crate::buffer::EncodedSample;
use crate::engine::EngineEvent;
use crate::log;
use crate::mp4::{annexb_to_avcc, parse_parameter_sets, AvccPacket};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::{Interface, VARIANT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};

const AAC_FRAME_SAMPLES: usize = 1024;
const AAC_SAMPLE_RATE: u32 = 48_000;
const AAC_FRAME_DURATION_100NS: i64 = 213_333;

/// Media Foundation sample that can safely be passed to the encoder thread
/// (MF samples are free-threaded/agile objects).
pub struct VideoSample(pub IMFSample);
unsafe impl Send for VideoSample {}

/// Raw frame from the capture thread: NV12, full frames without padding,
/// already in an MF sample with a system memory buffer (no extra copy in the
/// encoder thread). Repeated frames share the same buffer.
pub struct RawVideoFrame {
    pub pts: i64,
    /// Measured duration since the previous frame (100 ns), from the QPC clock.
    pub duration: i64,
    pub sample: VideoSample,
    /// True when the captured frame is black/empty (no picture).
    pub black: bool,
    /// Identity of the picture buffer. A repeated frame reuses the last buffer
    /// object, so an equal value means identical picture content. A freshly
    /// captured picture always gets a new buffer and a new value.
    pub buffer_id: usize,
}

/// Audio track index in a clip: 0 = PC/game sound (or the mixed track),
/// 1 = microphone (only when separate audio tracks are on).
pub const AUDIO_TRACK_GAME: u8 = 0;
pub const AUDIO_TRACK_MIC: u8 = 1;

/// Raw audio from the mixer: PCM 16 bit, 48 kHz, mono or stereo.
pub struct RawAudioBlock {
    pub pts: i64,
    pub pcm: Vec<i16>,
    /// Peak of each source in this block (0.0..1.0); used for the per-clip
    /// "no audio" check without any extra buffer.
    pub system_peak: f32,
    pub mic_peak: f32,
    /// 0 = PC/game (or mixed), 1 = microphone.
    pub track: u8,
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

/// Release guard for an object created with `IMFActivate::ActivateObject`.
/// Media Foundation requires `ShutdownObject` before the activation object and
/// the transform are released; otherwise hardware encoder sessions keep
/// their worker threads and GPU memory alive. If setup fails early, the guard
/// calls `ShutdownObject` on drop.
struct ActivateGuard {
    activate: IMFActivate,
    armed: bool,
}

impl ActivateGuard {
    fn new(activate: &IMFActivate) -> Self {
        Self {
            activate: activate.clone(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ActivateGuard {
    fn drop(&mut self) {
        if self.armed {
            unsafe {
                let _ = self.activate.ShutdownObject();
            }
        }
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

/// Names of all found H.264 encoder MFTs (name, is hardware). For automatic
/// setup and diagnostics.
pub fn available_video_encoders(pref: &str) -> Vec<(String, bool)> {
    enumerate_video_candidates(pref)
        .into_iter()
        .map(|c| (c.name, c.hardware))
        .collect()
}

/// Media-Foundation-Capability-Abfrage: aktiviert einen Encoder-MFT und laesst
/// ihn den H.264-Ausgangstyp (Codec, Groesse, Bildrate) und den NV12-Eingangstyp
/// aushandeln, ohne einen Stream zu starten. Kein Raten.
fn probe_video_candidate(cand: &MftCandidate, width: u32, height: u32, fps: u32) -> Result<()> {
    let width = (width & !1).max(2);
    let height = (height & !1).max(2);
    let fps = fps.max(1);
    let transform: IMFTransform = unsafe { cand.activate.ActivateObject()? };
    let _guard = ActivateGuard::new(&cand.activate);
    let attrs = unsafe { transform.GetAttributes()? };
    let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) } != 0;
    if is_async {
        unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)? };
    }

    let out_type = unsafe { MFCreateMediaType()? };
    unsafe {
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, 100_000)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
    }
    unsafe { transform.SetOutputType(0, &out_type, 0) }
        .with_context(|| format!("{}: H.264 output type not accepted", cand.name))?;

    let in_type = unsafe { MFCreateMediaType()? };
    unsafe {
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width)?;
        in_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
    }
    unsafe { transform.SetInputType(0, &in_type, 0) }
        .with_context(|| format!("{}: NV12 input type not accepted", cand.name))?;
    // `_guard` ruft ShutdownObject auf, bevor der Transform freigegeben wird.
    Ok(())
}

/// True, wenn mindestens ein Encoder fuer die Encoder-Praeferenz die
/// Kombination Aufloesung + FPS + Codec (H.264) laut Media Foundation kann.
pub fn video_supported(pref: &str, width: u32, height: u32, fps: u32) -> bool {
    // Idempotent wie in autotune; die UI ruft die Abfrage nur gecacht auf.
    unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    }
    let candidates = enumerate_video_candidates(pref);
    if candidates.is_empty() {
        return false;
    }
    candidates
        .iter()
        .any(|cand| probe_video_candidate(cand, width, height, fps).is_ok())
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

/// Finds video encoder MFTs. Order: requested hardware, then software.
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
            let name = activate_name(act, &format!("Hardware encoder {}", i + 1));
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
        let name = activate_name(act, &format!("Software encoder {}", i + 1));
        out.push(MftCandidate {
            name,
            activate: act.clone(),
            hardware: false,
        });
    }
    // Remove duplicate entries (same name + kind).
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert((c.name.clone(), c.hardware)));
    out
}

fn pack_u64(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

fn codec_set_u32(api: &ICodecAPI, key: &windows::core::GUID, value: u32) {
    let v = VARIANT::from(value);
    // Some encoders do not support every property. That is fine.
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

/// Chooses output timestamp and duration for one encoded video packet.
/// Input timing wins when it is valid (100 ns QPC base); unreliable MFT
/// timestamps never produce duplicates or 100 ns frames.
fn next_output_timing(
    input: Option<(i64, i64)>,
    mft_pts: Option<i64>,
    mft_dur: Option<i64>,
    last: Option<i64>,
    frame_dur: i64,
) -> (i64, i64) {
    let frame_dur = frame_dur.max(1);
    let valid = |p: i64| last.map_or(true, |l| p > l);
    let pts = match input {
        Some((p, _)) if valid(p) => p,
        _ => match mft_pts {
            Some(p) if valid(p) => p,
            _ => match last {
                Some(l) => l.saturating_add(frame_dur),
                None => 0,
            },
        },
    };
    let duration = match input {
        Some((_, d)) if d > 0 => d,
        _ => mft_dur.filter(|d| *d > 0).unwrap_or(frame_dur),
    };
    (pts, duration.max(1))
}

/// Result of a ProcessOutput call with the timestamps of the output sample.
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
    /// Black/empty flag of the input frame that produced this packet.
    pub black: bool,
}

pub struct VideoEncoder {
    label: String,
    hardware: bool,
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    /// Activation object that created `transform`; `ShutdownObject` runs
    /// before the transform is released.
    activate: IMFActivate,
    shutdown_done: bool,
    is_async: bool,
    output_provided_by_mft: bool,
    output_cb_size: u32,
    need_input: u32,
    last_out_pts: Option<i64>,
    /// Input timestamp as fallback if an MFT does not set an output timestamp
    /// (with the black flag of the input frame).
    pending_pts: VecDeque<(i64, i64, bool)>,
    config: Option<AvcConfig>,
    config_dirty: bool,
    frame_duration: i64,
    drain_done: bool,
    first_input_logged: bool,
}

impl VideoEncoder {
    fn open(activate: &IMFActivate, name: &str, hardware: bool, params: &VideoParams) -> Result<Self> {
        let transform: IMFTransform = unsafe { activate.ActivateObject()? };
        let mut guard = ActivateGuard::new(activate);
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

        // --- Output type (H.264) ---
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
            .with_context(|| format!("{name}: H.264 output type is not accepted"))?;

        // --- Input type (NV12, system memory) ---
        let in_type = unsafe { MFCreateMediaType()? };
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(params.width, params.height))?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(params.fps.max(1), 1))?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
            // NV12 with row stride = width (no padding).
            in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, params.width)?;
            in_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        }
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .with_context(|| format!("{name}: NV12 input type {}x{} is not accepted", params.width, params.height))?;

        // Log what the MFT really accepted for the input (size, stride) so a
        // size/stride mismatch between the sample buffer and the encoder is
        // visible in the log instead of only showing up as a ProcessOutput error.
        {
            let calc = unsafe { MFCalculateImageSize(&MFVideoFormat_NV12, params.width, params.height) };
            let mut accepted = String::from("not readable");
            if let Ok(acc) = unsafe { transform.GetInputCurrentType(0) } {
                let fs = unsafe { acc.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
                let stride = unsafe { acc.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.unwrap_or(0) as i32;
                accepted = format!("{}x{}, stride {}", fs >> 32, fs & 0xFFFF_FFFF, stride);
            }
            let d3d11 = unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) != 0;
            log::info(&format!(
                "Video encoder input check {}: NV12 {}x{} stride {} -> MFCalculateImageSize {:?}, accepted {}, D3D11-aware {}, sample buffer {} bytes",
                name,
                params.width,
                params.height,
                params.width,
                calc,
                accepted,
                d3d11,
                params.width as usize * params.height as usize * 3 / 2
            ));
        }

        // --- Codec properties (if supported) ---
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
            // No B-frames: low latency and simple timestamps.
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
            activate: activate.clone(),
            shutdown_done: false,
            is_async,
            output_provided_by_mft,
            output_cb_size: out_info.cbSize,
            need_input: 0,
            last_out_pts: None,
            pending_pts: VecDeque::new(),
            config: None,
            config_dirty: false,
            frame_duration,
            drain_done: false,
            first_input_logged: false,
        };
        enc.refresh_sequence_header();
        guard.disarm();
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

    /// New SPS/PPS since the last call (for the muxer).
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
                        log::info(&format!(
                            "Video encoder {}: new output type #{i} set after stream change, sequence header {}",
                            self.label,
                            if self.config.is_some() { "present" } else { "missing" }
                        ));
                        return Ok(());
                    }
                    Err(e) => last_err = Some(e),
                },
                Err(_) => break,
            }
        }
        Err(match last_err {
            Some(e) => anyhow!("Output type could not be set after stream change: {e}"),
            None => anyhow!("no output type available after stream change"),
        })
    }

    /// `drain_cont`: this call continues draining the output of an event that
    /// already delivered a sample. Async MFTs such as the Intel QSV encoder
    /// answer such a call (no pending METransformHaveOutput) with E_UNEXPECTED
    /// (0x8000FFFF) instead of MF_E_TRANSFORM_NEED_MORE_INPUT. That is not an
    /// error: the output is drained and the next event is awaited.
    fn process_one_output(&mut self, drain_cont: bool) -> Result<OutputStep> {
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

        // Always release samples/events, regardless of success or failure.
        let out_sample = unsafe { ManuallyDrop::take(&mut data_buffer.pSample) };
        let out_events = unsafe { ManuallyDrop::take(&mut data_buffer.pEvents) };
        drop(out_events);

        match hr {
            Ok(()) => {
                let sample = out_sample.ok_or_else(|| anyhow!("encoder returned no output sample"))?;
                let pts = unsafe { sample.GetSampleTime() }.ok();
                let duration = unsafe { sample.GetSampleDuration() }.ok();
                let data = sample_to_vec(&sample)?;
                Ok(OutputStep::Sample { data, pts, duration })
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(OutputStep::NeedMoreInput),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(OutputStep::StreamChanged),
            Err(e) if drain_cont && self.is_async && e.code().0 == 0x8000FFFFu32 as i32 => {
                Ok(OutputStep::NeedMoreInput)
            }
            Err(e) => Err(anyhow!("ProcessOutput failed: {e}")),
        }
    }

    /// Processes an output sample: normalize AVCC, detect keyframe,
    /// take SPS/PPS from the bitstream (if there was no sequence header).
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
        let black = fallback.map(|(_, _, b)| b).unwrap_or(false);
        // The input frames already carry the QPC time base in 100 ns units.
        // Some MFTs (QSV, software H.264) return rounded, repeated or missing
        // output timestamps. Using those would create 100 ns "frames" and
        // kill the hardware encoder. Therefore the matching input timestamp
        // is authoritative; MFT values are only a fallback and the result is
        // always strictly increasing by at least one real frame duration.
        let (pts, duration) = next_output_timing(
            fallback.map(|(p, d, _)| (p, d)),
            pts,
            duration,
            self.last_out_pts,
            self.frame_duration,
        );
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
            outputs.push(RawEncodedVideo {
                pts,
                duration,
                avcc,
                black,
            });
        }
        Ok(())
    }

    /// Queries all pending MFT events (asynchronous only).
    fn poll_events(&mut self, outputs: &mut Vec<RawEncodedVideo>) -> Result<usize> {
        let mut handled = 0usize;
        for _ in 0..100_000 {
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
                Err(e) => return Err(anyhow!("MFT event could not be read: {e}")),
            };
            let ev_type = unsafe { event.GetType()? };
            let ev_status = unsafe { event.GetStatus()? };
            if ev_status.is_err() {
                return Err(anyhow!("MFT reports an error in the event: {}", ev_status.message()));
            }
            handled += 1;

            if ev_type == METransformNeedInput.0 as u32 {
                self.need_input = self.need_input.saturating_add(1);
            } else if ev_type == METransformHaveOutput.0 as u32 {
                // An async MFT may queue more than one output sample behind one
                // event. Drain ProcessOutput until the MFT needs more input.
                let mut first = true;
                loop {
                    match self.process_one_output(!first)? {
                        OutputStep::Sample { data, pts, duration } => {
                            self.handle_output_data(data, pts, duration, outputs)?
                        }
                        OutputStep::NeedMoreInput => break,
                        OutputStep::StreamChanged => {
                            // The first ProcessOutput of QSV/Intel MFTs answers with
                            // a stream change (the real output type arrives here).
                            // Do NOT call ProcessOutput again right away: an async
                            // MFT returns E_UNEXPECTED (0x8000FFFF = "Catastrophic
                            // failure") without a new METransformHaveOutput event.
                            // Set the new output type and go back to the event loop.
                            log::info(&format!(
                                "Video encoder {}: output type changed (stream change), waiting for the next output event",
                                self.label
                            ));
                            self.renegotiate_output()?;
                            break;
                        }
                    }
                    first = false;
                }
            } else if ev_type == METransformDrainComplete.0 as u32 {
                self.drain_done = true;
            } else if ev_type == MEError.0 as u32 {
                return Err(anyhow!("MFT reports MEError"));
            }
        }
        Ok(handled)
    }

    fn submit(&mut self, frame: RawVideoFrame) -> Result<()> {
        let duration = frame.duration.max(1);
        if !self.first_input_logged {
            self.first_input_logged = true;
            let len = unsafe { frame.sample.0.GetTotalLength() }.unwrap_or(0);
            log::info(&format!(
                "Video encoder {} first input sample: {} bytes, pts {}, duration {}",
                self.label, len, frame.pts, duration
            ));
        }
        unsafe {
            frame.sample.0.SetSampleTime(frame.pts)?;
            frame.sample.0.SetSampleDuration(duration)?;
        }
        if let Err(e) = unsafe { self.transform.ProcessInput(0, &frame.sample.0, 0) } {
            return Err(anyhow!("ProcessInput failed: {e}"));
        }
        self.pending_pts.push_back((frame.pts, duration, frame.black));
        Ok(())
    }

    /// Number of frames submitted to the MFT whose output packet is not out yet.
    fn queued_inputs(&self) -> usize {
        self.pending_pts.len()
    }

    /// Synchronous MFT (software): one frame in, all available outputs out.
    fn feed_sync(&mut self, frame: RawVideoFrame, outputs: &mut Vec<RawEncodedVideo>) -> Result<()> {
        self.submit(frame)?;
        loop {
            match self.process_one_output(false)? {
                OutputStep::Sample { data, pts, duration } => {
                    // Software encoders may first deliver a stream change.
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

    /// Asynchronous MFT (hardware): process events, fill free input slots.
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
        // Collect events (HaveOutput) triggered by ProcessInput right away.
        self.poll_events(outputs)?;
        Ok(())
    }

    /// Feeds one NV12 frame synchronously (used by the clip editor's
    /// hardware re-encode) and appends any finished H.264 packets.
    pub fn encode_frame(
        &mut self,
        frame: RawVideoFrame,
        outputs: &mut Vec<RawEncodedVideo>,
    ) -> Result<()> {
        if !self.is_async {
            return self.feed_sync(frame, outputs);
        }
        let mut pending: VecDeque<RawVideoFrame> = VecDeque::new();
        pending.push_back(frame);
        let start = std::time::Instant::now();
        loop {
            self.poll_events(outputs)?;
            while self.need_input > 0 {
                match pending.pop_front() {
                    Some(f) => {
                        self.submit(f)?;
                        self.need_input -= 1;
                    }
                    None => break,
                }
            }
            if pending.is_empty() {
                self.poll_events(outputs)?;
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(anyhow!("encoder did not accept the frame in time"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Processes output samples without waiting for another event. Safe for
    /// sync and async MFTs; stops when the MFT needs more input.
    fn drain_available_outputs(&mut self, outputs: &mut Vec<RawEncodedVideo>) -> Result<()> {
        loop {
            // No output event is pending here, so an async MFT may answer the
            // first call with E_UNEXPECTED: that means "no more output now".
            match self.process_one_output(true)? {
                OutputStep::Sample { data, pts, duration } => {
                    self.handle_output_data(data, pts, duration, outputs)?;
                }
                OutputStep::NeedMoreInput => break,
                OutputStep::StreamChanged => {
                    log::info(&format!(
                        "Video encoder {}: output type changed (stream change) while draining",
                        self.label
                    ));
                    self.renegotiate_output()?;
                    if self.is_async {
                        // Wait for the next METransformHaveOutput event.
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Sends end-of-stream, drains every remaining packet and reports an error
    /// when the encoder does not finish the drain in time. A silent timeout
    /// must never be treated as a successful export.
    pub fn finish_encoding(&mut self, outputs: &mut Vec<RawEncodedVideo>) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        if !self.is_async {
            return self.drain_available_outputs(outputs);
        }
        self.drain_done = false;
        let start = std::time::Instant::now();
        while !self.drain_done {
            self.poll_events(outputs)?;
            if self.drain_done {
                break;
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err(anyhow!(
                    "encoder {} did not finish draining after end of stream",
                    self.label
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Process any output that is still inside the MFT without a queued event.
        self.drain_available_outputs(outputs)?;
        self.poll_events(outputs)?;
        Ok(())
    }

    /// Stops the transform and releases the hardware session. Idempotent;
    /// also runs on drop so no error path can leak an encoder session.
    fn shutdown(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
        // Drop all queued MFT events before shutdown.
        if let Some(events) = self.events.as_ref() {
            for _ in 0..128 {
                match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(ev) => drop(ev),
                    Err(_) => break,
                }
            }
        }
        unsafe {
            let _ = self.activate.ShutdownObject();
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Video worker
// ---------------------------------------------------------------------------

/// Opens the next usable H.264 encoder after `*next_idx` (hardware first,
/// software last). `Ok(None)` means no candidates are left. Open failures are
/// logged and skipped so a file encode can fall back to the software encoder.
pub fn open_next_encoder(
    params: &VideoParams,
    next_idx: &mut usize,
) -> Result<Option<VideoEncoder>> {
    let candidates = enumerate_video_candidates(&params.encoder);
    if candidates.is_empty() {
        return Err(anyhow!("No H.264 encoder (Media Foundation) found."));
    }
    while *next_idx < candidates.len() {
        let cand = &candidates[*next_idx];
        *next_idx += 1;
        match VideoEncoder::open(&cand.activate, &cand.name, cand.hardware, params) {
            Ok(enc) => return Ok(Some(enc)),
            Err(e) => {
                log::warn(&format!(
                    "Editor: video encoder {} not usable: {e:#}",
                    cand.name
                ));
            }
        }
    }
    Ok(None)
}

/// Frame flow counters of one video pipeline: frames sent by the capture
/// thread against packets emitted by the encoder thread, with every drop
/// cause counted separately.
#[derive(Default)]
pub struct VideoFlow {
    /// Frames handed from the capture thread to the encoder channel.
    sent: AtomicU64,
    /// Frames taken from the channel by the encoder thread.
    received: AtomicU64,
    /// Frames rejected because they arrived closer than 0.9 frame duration
    /// to the previous accepted frame AND carry the same picture buffer
    /// (a duplicate repeat of the frame already accepted).
    gap_dropped: AtomicU64,
    /// Frames closer than 0.9 frame duration that carry a NEW picture (new
    /// capture buffer). They are kept, so no real frame is lost.
    subframe_kept: AtomicU64,
    /// Spacing (to the last accepted frame) of every frame closer than
    /// 0.9 frame duration: under 1 ms, 1-5 ms, 5 ms up to the 0.9 limit.
    gap_lt_1ms: AtomicU64,
    gap_1_5ms: AtomicU64,
    gap_5_15ms: AtomicU64,
    /// Frames rejected because the encoder input queue was full.
    queue_dropped: AtomicU64,
    /// Encoder packets dropped because no SPS/PPS (sequence header) existed yet.
    no_config_dropped: AtomicU64,
    /// Encoder packets sent to the engine.
    emitted: AtomicU64,
    /// Accepted or queued frames lost when the encoder restarted after an error.
    restart_dropped: AtomicU64,
    /// Frames still queued or inside the encoder when the pipeline stopped.
    in_flight_at_stop: AtomicU64,
    /// Counters at the last log line, for per-recording deltas.
    logged: Mutex<FlowCounts>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct FlowCounts {
    sent: u64,
    received: u64,
    gap: u64,
    subframe: u64,
    gap_lt_1ms: u64,
    gap_1_5ms: u64,
    gap_5_15ms: u64,
    queue: u64,
    no_config: u64,
    emitted: u64,
    restart: u64,
}

impl VideoFlow {
    pub fn count_sent(&self) {
        self.sent.fetch_add(1, Ordering::Relaxed);
    }

    fn counts(&self) -> FlowCounts {
        FlowCounts {
            sent: self.sent.load(Ordering::Relaxed),
            received: self.received.load(Ordering::Relaxed),
            gap: self.gap_dropped.load(Ordering::Relaxed),
            subframe: self.subframe_kept.load(Ordering::Relaxed),
            gap_lt_1ms: self.gap_lt_1ms.load(Ordering::Relaxed),
            gap_1_5ms: self.gap_1_5ms.load(Ordering::Relaxed),
            gap_5_15ms: self.gap_5_15ms.load(Ordering::Relaxed),
            queue: self.queue_dropped.load(Ordering::Relaxed),
            no_config: self.no_config_dropped.load(Ordering::Relaxed),
            emitted: self.emitted.load(Ordering::Relaxed),
            restart: self.restart_dropped.load(Ordering::Relaxed),
        }
    }

    /// Logs frames sent against packets emitted since the last call (or since
    /// the pipeline started), with every drop cause. The caller says which
    /// recording this covers (for example "long recording" or "clip save").
    pub fn log_since_last(&self, label: &str) {
        let cur = self.counts();
        let mut base = self.logged.lock().unwrap_or_else(|e| e.into_inner());
        let d = FlowCounts {
            sent: cur.sent.saturating_sub(base.sent),
            received: cur.received.saturating_sub(base.received),
            gap: cur.gap.saturating_sub(base.gap),
            subframe: cur.subframe.saturating_sub(base.subframe),
            gap_lt_1ms: cur.gap_lt_1ms.saturating_sub(base.gap_lt_1ms),
            gap_1_5ms: cur.gap_1_5ms.saturating_sub(base.gap_1_5ms),
            gap_5_15ms: cur.gap_5_15ms.saturating_sub(base.gap_5_15ms),
            queue: cur.queue.saturating_sub(base.queue),
            no_config: cur.no_config.saturating_sub(base.no_config),
            emitted: cur.emitted.saturating_sub(base.emitted),
            restart: cur.restart.saturating_sub(base.restart),
        };
        let in_flight = self.in_flight_at_stop.load(Ordering::Relaxed);
        let missing = d.sent.saturating_sub(d.emitted);
        let in_channel = d.sent.saturating_sub(d.received);
        let known = d.gap + d.queue + d.no_config + d.restart + in_flight + in_channel;
        let other = missing.saturating_sub(known);
        let closer = d.gap + d.subframe;
        log::info(&format!(
            "Video frames ({label}): {} sent by capture, {} taken by encoder, {} packets emitted; {} frames without a packet ({} duplicate repeats dropped closer than 0.9 frame with the same picture buffer, {} because the input queue was full, {} without SPS/PPS, {} dropped on an encoder restart, {} still in the encoder at stop, {} in the channel, {} other). Closer than 0.9 frame: {} frames (spacing under 1 ms: {}, 1-5 ms: {}, 5 ms to limit: {}); of these {} carried a new picture and were kept.",
            d.sent, d.received, d.emitted, missing, d.gap, d.queue, d.no_config, d.restart, in_flight, in_channel, other, closer, d.gap_lt_1ms, d.gap_1_5ms, d.gap_5_15ms, d.subframe
        ));
        *base = cur;
    }
}

/// Starts the video encoder thread. `rx` delivers raw frames from the capture thread.
pub fn spawn_video_worker(
    params: VideoParams,
    rx: Receiver<RawVideoFrame>,
    events: Sender<EngineEvent>,
    generation: u32,
    webcam: Option<crate::webcam::WebcamComposite>,
    input_overlay: Option<crate::input::InputCompositor>,
    mem: std::sync::Arc<crate::mem::MemCounters>,
    flow: std::sync::Arc<VideoFlow>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("saintclip-video-enc".into())
        .spawn(move || {
            let events_panic = events.clone();
            log::guard_worker(
                "saintclip-video-enc",
                |msg| {
                    let _ = events_panic.send(EngineEvent::VideoFatal {
                        generation,
                        message: format!("Video encoder thread panicked: {msg}"),
                    });
                },
                || {
                    video_worker_main(params, rx, events, generation, webcam, input_overlay, mem, flow)
                },
            );
        })
        .expect("video encoder thread could not be started")
}

fn video_worker_main(
    params: VideoParams,
    rx: Receiver<RawVideoFrame>,
    events: Sender<EngineEvent>,
    generation: u32,
    webcam: Option<crate::webcam::WebcamComposite>,
    input_overlay: Option<crate::input::InputCompositor>,
    mem: std::sync::Arc<crate::mem::MemCounters>,
    flow: std::sync::Arc<VideoFlow>,
) {
    let frame_bytes = params.width as usize * params.height as usize * 3 / 2;
    // Channel capacity (2 frames) plus the pending queue is the encoder's
    // share of MF frame buffers; published for the memory log line.
    let publish_queue = |pending_len: usize| {
        let frames = pending_len + 2;
        crate::mem::MemCounters::set(&mem.encoder_queue_frames, frames);
        crate::mem::MemCounters::set(&mem.encoder_queue_bytes, frames * frame_bytes);
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let candidates = enumerate_video_candidates(&params.encoder);
    if candidates.is_empty() {
        let _ = events.send(EngineEvent::VideoFatal {
            generation,
            message: "No H.264 encoder (Media Foundation) found.".into(),
        });
        unsafe { CoUninitialize() }
        return;
    }
    log::info(&format!(
        "Video encoder candidates ({}): {}",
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
                    "Video encoder active: {} [{}], {}x{} @ {} fps, {} kbit/s",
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
                log::warn(&format!("Video encoder not usable: {last_error}"));
            }
        }
    }

    let Some(mut enc) = active else {
        let _ = events.send(EngineEvent::VideoFatal {
            generation,
            message: format!("No video encoder can be started. Last error: {last_error}"),
        });
        drop(candidates);
        unsafe { CoUninitialize() }
        return;
    };

    crate::mem::MemCounters::set(
        &mem.encoder_output_buffer,
        enc.output_cb_size.max(1024 * 1024) as usize,
    );
    publish_queue(0);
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
    // (pts, picture buffer id) of the last accepted frame.
    let last_accepted: std::cell::Cell<(Option<i64>, Option<usize>)> = std::cell::Cell::new((None, None));
    let mut pending: VecDeque<RawVideoFrame> = VecDeque::new();
    let mut outputs: Vec<RawEncodedVideo> = Vec::new();
    let mut consecutive_errors = 0u32;
    let mut warned_missing_config = false;

    // One place that decides about a received frame: a frame closer than 0.9
    // frame duration to the last accepted frame is dropped ONLY when it is a
    // duplicate (same picture buffer, identical content). A new picture is
    // kept even when the capture timer delivers it a little early. The spacing
    // of every closer-than-limit frame is counted in a small histogram.
    let accept_frame = |frame: RawVideoFrame, pending: &mut VecDeque<RawVideoFrame>| {
        flow.received.fetch_add(1, Ordering::Relaxed);
        if pending.len() >= 4 {
            flow.queue_dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let (last_pts, last_buf) = last_accepted.get();
        let gap = last_pts.map(|lp| frame.pts.saturating_sub(lp));
        if let Some(g) = gap.filter(|g| *g < frame_min_gap) {
            if g < 10_000 {
                flow.gap_lt_1ms.fetch_add(1, Ordering::Relaxed);
            } else if g < 50_000 {
                flow.gap_1_5ms.fetch_add(1, Ordering::Relaxed);
            } else {
                flow.gap_5_15ms.fetch_add(1, Ordering::Relaxed);
            }
            if last_buf == Some(frame.buffer_id) {
                // Same picture buffer as the last accepted frame: identical
                // content, a duplicate. Safe to drop.
                flow.gap_dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // New picture delivered early: keep it instead of losing it.
            flow.subframe_kept.fetch_add(1, Ordering::Relaxed);
        }
        last_accepted.set((Some(frame.pts), Some(frame.buffer_id)));
        if let Some(w) = &webcam {
            w.apply(&frame.sample.0, params.width, params.height);
        }
        if let Some(i) = &input_overlay {
            i.apply(&frame.sample.0, params.width, params.height);
        }
        pending.push_back(frame);
    };

    'outer: loop {
        // --- Accept frames (max. 4 in the queue) ---
        // 4 ms idle timeout: input frames wake the thread at once, the timeout
        // only polls late MFT output events. 2 ms woke the thread 500 times per
        // second even when nothing was pending.
        match rx.recv_timeout(Duration::from_millis(4)) {
            Ok(frame) => accept_frame(frame, &mut pending),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break 'outer,
        }
        // Take more frames without waiting while there is space.
        while pending.len() < 4 {
            match rx.try_recv() {
                Ok(frame) => accept_frame(frame, &mut pending),
                Err(_) => break,
            }
        }

        // --- Feed encoder ---
        publish_queue(pending.len());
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
                "Video encoder {} reports an error (#{consecutive_errors}): {e:#}",
                enc.label()
            ));

            // Restart with the next candidate (usually the software fallback).
            flow.restart_dropped.fetch_add(
                (pending.len() + outputs.len() + enc.queued_inputs()) as u64,
                Ordering::Relaxed,
            );
            outputs.clear();
            pending.clear();
            enc.shutdown();
            last_accepted.set((None, None));

            let mut reopened: Option<VideoEncoder> = None;
            while next_idx < candidates.len() {
                let cand = &candidates[next_idx];
                next_idx += 1;
                match VideoEncoder::open(&cand.activate, &cand.name, cand.hardware, &params) {
                    Ok(new_enc) => {
                        log::info(&format!(
                            "Video encoder switched to: {} [{}]",
                            new_enc.label(),
                            if new_enc.is_hardware() { "Hardware" } else { "Software" }
                        ));
                        reopened = Some(new_enc);
                        break;
                    }
                    Err(open_err) => {
                        last_error = format!("{}: {open_err:#}", cand.name);
                        log::warn(&format!("Video encoder not usable: {last_error}"));
                    }
                }
            }

            match reopened {
                Some(new_enc) => {
                    enc = new_enc;
                    consecutive_errors = 0;
                    crate::mem::MemCounters::set(
                        &mem.encoder_output_buffer,
                        enc.output_cb_size.max(1024 * 1024) as usize,
                    );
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
                            "Video encoder failed and no fallback can be started: {last_error}"
                        ),
                    });
                    break 'outer;
                }
            }
        }

        // Report config changes (SPS/PPS) before the packets.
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
                // Force an IDR if there is no keyframe flag in the bitstream?
                // No: keyframe = NAL type 5, that is reliable.
                let sample = EncodedSample {
                    pts: pkt.pts,
                    duration: pkt.duration,
                    data: pkt.avcc.data,
                    keyframe: pkt.avcc.keyframe,
                    audio_system_peak: 0.0,
                    audio_mic_peak: 0.0,
                    black: pkt.black,
                };
                if events.send(EngineEvent::VideoPacket { generation, sample }).is_err() {
                    break 'outer;
                }
                flow.emitted.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            if !outputs.is_empty() && !warned_missing_config {
                warned_missing_config = true;
                log::warn(&format!(
                    "Video encoder {} delivers packets, but no SPS/PPS (sequence header) yet. Packets are discarded until the header is there.",
                    enc.label()
                ));
            }
            flow.no_config_dropped
                .fetch_add(outputs.len() as u64, Ordering::Relaxed);
            outputs.clear();
        }
    }

    flow.in_flight_at_stop.store(
        (pending.len() + enc.queued_inputs() + outputs.len()) as u64,
        Ordering::Relaxed,
    );
    // Release samples and the encoder session before CoUninitialize.
    // Releasing the MFT after CoUninitialize leaks encoder session threads
    // and memory (or crashes in an unloaded in-proc server).
    drop(pending);
    drop(outputs);
    enc.shutdown();
    drop(enc);
    drop(candidates);
    crate::mem::MemCounters::set(&mem.encoder_queue_frames, 0);
    crate::mem::MemCounters::set(&mem.encoder_queue_bytes, 0);
    crate::mem::MemCounters::set(&mem.encoder_output_buffer, 0);
    log::info("Video encoder stopped.");
    unsafe { CoUninitialize() }
}

// ---------------------------------------------------------------------------
// AAC encoder
// ---------------------------------------------------------------------------

pub struct AacEncoder {
    transform: IMFTransform,
    activate: IMFActivate,
    shutdown_done: bool,
    label: String,
    bitrate_bps: u32,
    output_provided_by_mft: bool,
    output_cb_size: u32,
    pending_pts: VecDeque<(i64, i64)>,
    last_out_pts: Option<i64>,
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AacEncoder {
    pub fn open(bitrate_bps: u32, channels: u16) -> Result<Self> {
        let channels = if channels == 1 { 1 } else { 2 };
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
        let mut last_err = String::from("no AAC encoder MFT found");
        for (i, act) in candidates.iter().enumerate() {
            let name = activate_name(act, &format!("AAC encoder {}", i + 1));
            match Self::open_activate(act, &name, bitrate_bps, channels) {
                Ok(enc) => {
                    log::info(&format!(
                        "Audio encoder active: {name} (AAC-LC 48 kHz {}, {} kbit/s)",
                        if channels == 1 { "mono" } else { "stereo" },
                        enc.bitrate_bps() / 1000
                    ));
                    return Ok(enc);
                }
                Err(e) => {
                    last_err = format!("{name}: {e:#}");
                    log::warn(&format!("AAC encoder not usable: {last_err}"));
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
            out_type.SetUINT32(
                &MF_MT_AUDIO_CHANNEL_MASK,
                if channels == 1 { 0x4 } else { 0x3 }, // mono center | stereo FL+FR
            )?;
            // The Microsoft AAC encoder requires AVG_BYTES_PER_SECOND (bytes/s),
            // not AvgBitrate. If the attribute is missing, 0xC00D36E6 occurs.
            out_type.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                ((bitrate_bps as u64 + 7) / 8).max(1) as u32,
            )?;
            out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // 0 = raw AAC frame (no ADTS)
            out_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?; // AAC-LC
        }
        Ok(out_type)
    }

    fn open_activate(
        activate: &IMFActivate,
        name: &str,
        bitrate_bps: u32,
        channels: u16,
    ) -> Result<Self> {
        let channels = if channels == 1 { 1 } else { 2 };
        let transform: IMFTransform = unsafe { activate.ActivateObject()? };
        let mut guard = ActivateGuard::new(activate);
        let bitrate_bps = bitrate_bps.clamp(96_000, 256_000);
        let block_align = channels as u32 * 2;
        let channel_mask = if channels == 1 { 0x4 } else { 0x3 };

        // 1. Set the PCM input first (16 bit, 48 kHz, mono or stereo).
        let in_type = unsafe { MFCreateMediaType()? };
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_SAMPLE_RATE)?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
            in_type.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                AAC_SAMPLE_RATE * block_align,
            )?;
            in_type.SetUINT32(&MF_MT_AUDIO_CHANNEL_MASK, channel_mask)?;
        }
        unsafe { transform.SetInputType(0, &in_type, 0) }.with_context(|| {
            format!(
                "PCM input type (16 bit, 48 kHz, {}) is not accepted",
                if channels == 1 { "mono" } else { "stereo" }
            )
        })?;

        // 2. Test the preferred AAC output (AAC-LC, 48 kHz, raw frame).
        let preferred = Self::build_output_type(AAC_SAMPLE_RATE, channels, bitrate_bps)?;
        let mut accepted = false;
        let mut last_err: Option<windows::core::Error> = None;
        match unsafe { transform.SetOutputType(0, &preferred, 0) } {
            Ok(()) => accepted = true,
            Err(e) => {
                log::warn(&format!(
                    "{name}: preferred AAC output type ({} kbit/s) rejected ({e}); trying offered types.",
                    bitrate_bps / 1000
                ));
                last_err = Some(e);
            }
        }
        if !accepted {
            // 3. Try the output types offered by the MFT one by one.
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
                // MP4 needs raw AAC frames; 48 kHz and the chosen channel count.
                if rate != AAC_SAMPLE_RATE || ch != channels as u32 || payload != 0 {
                    continue;
                }
                match unsafe { transform.SetOutputType(0, &candidate, 0) } {
                    Ok(()) => {
                        accepted = true;
                        log::info(&format!(
                            "{name}: accepted offered AAC output type #{} ({} Hz, {} ch, raw AAC frame).",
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
                .unwrap_or_else(|| "no suitable type offered".to_string());
            bail!("AAC output type is not accepted ({detail})");
        }

        // 4. Check and log the output type that was actually set.
        let current = unsafe { transform.GetOutputCurrentType(0) }
            .context("set AAC output type not readable")?;
        let rate = unsafe { current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
        let ch = unsafe { current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
        let payload = unsafe { current.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE) }.unwrap_or(0);
        let bytes_per_sec = unsafe { current.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND) }.unwrap_or(0);
        if rate != AAC_SAMPLE_RATE || ch != channels as u32 {
            bail!("AAC encoder returns an unexpected format: {rate} Hz, {ch} channels");
        }
        if payload != 0 {
            bail!("AAC encoder returns ADTS instead of raw AAC (payload type {payload})");
        }
        let user_data = Self::read_user_data(&current);
        log::info(&format!(
            "{name}: AAC output accepted: {} Hz, {} ch, {} kbit/s, payload type {}, MF_MT_USER_DATA {}",
            rate,
            ch,
            bytes_per_sec as u64 * 8 / 1000,
            payload,
            if user_data.is_empty() {
                "(empty)".to_string()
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

        let enc = Self {
            transform,
            activate: activate.clone(),
            shutdown_done: false,
            label: name.to_string(),
            output_provided_by_mft,
            output_cb_size: out_info.cbSize,
            pending_pts: VecDeque::new(),
            last_out_pts: None,
            bitrate_bps,
        };
        guard.disarm();
        Ok(enc)
    }

    /// Stops the transform and releases the activation object. Idempotent;
    /// also runs on drop so no error path can leak the encoder session.
    fn shutdown(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.activate.ShutdownObject();
        }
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
                let sample = out_sample.ok_or_else(|| anyhow!("AAC encoder returned no sample"))?;
                let pts = unsafe { sample.GetSampleTime() }.ok();
                let duration = unsafe { sample.GetSampleDuration() }.ok();
                let data = sample_to_vec(&sample)?;
                Ok(OutputStep::Sample { data, pts, duration })
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(OutputStep::NeedMoreInput),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(OutputStep::StreamChanged),
            Err(e) => Err(anyhow!("AAC ProcessOutput failed: {e}")),
        }
    }

    fn drain_outputs(&mut self, out: &mut Vec<(i64, Vec<u8>)>) -> Result<()> {
        loop {
            match self.process_one_output()? {
                OutputStep::Sample { data, pts, duration } => {
                    let fallback = self.pending_pts.pop_front();
                    let (p, _) = next_output_timing(
                        fallback,
                        pts,
                        duration,
                        self.last_out_pts,
                        AAC_FRAME_DURATION_100NS,
                    );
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

    /// Encodes exactly 1024 stereo frames (4096 bytes PCM16). Returns finished AAC frames.
    pub fn encode(&mut self, pts: i64, pcm_le: &[u8]) -> Result<Vec<(i64, Vec<u8>)>> {
        let sample = make_input_sample(pcm_le, pts, AAC_FRAME_DURATION_100NS)?;
        if let Err(e) = unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            if e.code() == MF_E_NOTACCEPTING {
                // Encoder wants to collect output first: drain outputs and send again.
                let mut out = Vec::new();
                self.drain_outputs(&mut out)?;
                let sample = make_input_sample(pcm_le, pts, AAC_FRAME_DURATION_100NS)?;
                self.pending_pts.push_back((pts, AAC_FRAME_DURATION_100NS));
                unsafe { self.transform.ProcessInput(0, &sample, 0) }
                    .context("AAC ProcessInput failed")?;
                self.drain_outputs(&mut out)?;
                return Ok(out);
            }
            return Err(anyhow!("AAC ProcessInput failed: {e}"));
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

/// Starts the audio encoder thread. `rx` delivers PCM blocks from the mixer.
pub fn spawn_audio_worker(
    rx: Receiver<RawAudioBlock>,
    events: Sender<EngineEvent>,
    generation: u32,
    bitrate_bps: u32,
    channels: u16,
    separate: bool,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("saintclip-audio-enc".into())
        .spawn(move || {
            let events_panic = events.clone();
            log::guard_worker(
                "saintclip-audio-enc",
                |msg| {
                    let _ = events_panic.send(EngineEvent::AudioUnavailable {
                        generation,
                        message: format!("Audio encoder thread panicked: {msg}"),
                    });
                },
                || audio_worker_main(rx, events, generation, bitrate_bps, channels, separate),
            );
        })
        .expect("audio encoder thread could not be started")
}

fn audio_worker_main(
    rx: Receiver<RawAudioBlock>,
    events: Sender<EngineEvent>,
    generation: u32,
    bitrate_bps: u32,
    channels: u16,
    separate: bool,
) {
            let channels = if channels == 1 { 1u16 } else { 2u16 };
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let track_count = if separate { 2usize } else { 1usize };
            let mut encs: Vec<AacEncoder> = Vec::with_capacity(track_count);
            for _ in 0..track_count {
                match AacEncoder::open(bitrate_bps, channels) {
                    Ok(e) => encs.push(e),
                    Err(e) => {
                        let _ = events.send(EngineEvent::AudioUnavailable {
                            generation,
                            message: format!("AAC encoder not available: {e:#}"),
                        });
                        for mut old in encs {
                            old.shutdown();
                        }
                        unsafe { CoUninitialize() }
                        return;
                    }
                }
            }
            let mut pcm_bytes: Vec<Vec<u8>> = (0..track_count)
                .map(|_| Vec::with_capacity(AAC_FRAME_SAMPLES * channels as usize * 2))
                .collect();
            let mut peaks: Vec<VecDeque<(f32, f32)>> = (0..track_count)
                .map(|_| VecDeque::new())
                .collect();
            let mut encoded_frames: u64 = 0;
            let mut logged_first = false;
            'audio: while let Ok(block) = rx.recv() {
                let expected = AAC_FRAME_SAMPLES * channels as usize;
                if block.pcm.len() != expected {
                    continue; // Mixer always delivers exactly 1024 frames.
                }
                let idx = if separate {
                    (block.track as usize).min(track_count - 1)
                } else {
                    0
                };
                pcm_bytes[idx].clear();
                for s in &block.pcm {
                    pcm_bytes[idx].extend_from_slice(&s.to_le_bytes());
                }
                peaks[idx].push_back((block.system_peak, block.mic_peak));
                while peaks[idx].len() > 64 {
                    let _ = peaks[idx].pop_front();
                }
                let enc = &mut encs[idx];
                match enc.encode(block.pts, &pcm_bytes[idx]) {
                    Ok(frames) => {
                        for (pts, data) in frames {
                            let (system_peak, mic_peak) = peaks[idx].pop_front().unwrap_or((0.0, 0.0));
                            encoded_frames += 1;
                            if !logged_first {
                                logged_first = true;
                                log::info(&format!(
                                    "AAC encoder {} delivers first packets ({} bytes).",
                                    enc.label, data.len()
                                ));
                            }
                            let sample = EncodedSample {
                                pts,
                                duration: AAC_FRAME_DURATION_100NS,
                                data,
                                keyframe: true, // not relevant for audio
                                audio_system_peak: system_peak,
                                audio_mic_peak: mic_peak,
                                black: false,
                            };
                            if events
                                .send(EngineEvent::AudioPacket {
                                    generation,
                                    sample,
                                    track: idx as u8,
                                })
                                .is_err()
                            {
                                break 'audio;
                            }
                        }
                    }
                    Err(e) => {
                        let _ = events.send(EngineEvent::AudioUnavailable {
                            generation,
                            message: format!("AAC encoder error: {e:#}"),
                        });
                        break 'audio;
                    }
                }
            }
            log::info(&format!(
                "Audio encoder {} stopped ({encoded_frames} AAC frames encoded).",
                encs.iter().map(|e| e.label.as_str()).collect::<Vec<_>>().join(" + ")
            ));
            // Release the MFT before CoUninitialize (see video worker).
            for mut enc in encs {
                enc.shutdown();
            }
            unsafe { CoUninitialize() }
}

/// Encodes one silent AAC frame for the configured bitrate and channel count.
/// Used to fill missing audio frames so every audio track has the video length.
/// The result is cached per bitrate/channels: one encoder start per setting,
/// not one per clip save.
pub fn silence_aac_frame(bitrate_bps: u32, channels: u16) -> Option<Vec<u8>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    let channels = if channels == 1 { 1u16 } else { 2u16 };
    static CACHE: OnceLock<Mutex<HashMap<(u32, u16), Option<Vec<u8>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock() {
        if let Some(hit) = map.get(&(bitrate_bps, channels)) {
            return hit.clone();
        }
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let result = (|| {
        let mut enc = AacEncoder::open(bitrate_bps, channels).ok()?;
        let pcm = vec![0u8; AAC_FRAME_SAMPLES * channels as usize * 2];
        // An AAC encoder buffers the first input frames (priming), so feed a
        // few silent frames and take the first finished raw AAC frame.
        let mut found: Option<Vec<u8>> = None;
        for i in 0..8i64 {
            match enc.encode(i * AAC_FRAME_DURATION_100NS, &pcm) {
                Ok(frames) => {
                    if let Some((_, data)) = frames.into_iter().next() {
                        found = Some(data);
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        enc.shutdown();
        found
    })();
    unsafe { CoUninitialize() }
    if let Ok(mut map) = cache.lock() {
        map.insert((bitrate_bps, channels), result.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_timing_uses_input_frame_duration_at_60_fps() {
        // 60 fps = 16.6 ms per frame in 100 ns units.
        let frame = 10_000_000 / 60;
        assert_eq!(frame, 166_666);
        let (p0, d0) = next_output_timing(Some((1_000, frame)), Some(0), Some(0), None, frame);
        assert_eq!((p0, d0), (1_000, frame));
        // A repeated MFT timestamp must not collapse the frame to 100 ns.
        let (p1, d1) = next_output_timing(
            Some((1_000 + frame, frame)),
            Some(0),
            Some(1),
            Some(p0),
            frame,
        );
        assert_eq!(p1 - p0, frame);
        assert!((d1 as f64 / 10_000_000.0 - 0.0166).abs() < 0.001);
        // Without input timing, a bad MFT timestamp advances by a full frame.
        let (p2, d2) = next_output_timing(None, Some(0), None, Some(p1), frame);
        assert_eq!(p2 - p1, frame);
        assert_eq!(d2, frame);
    }
}
