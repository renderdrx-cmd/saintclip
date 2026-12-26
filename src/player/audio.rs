//! PCM-Bereich einer Audiospur fuer den Editor-Export.
//!
//! Der Player benutzt diesen Weg nicht: er dekodiert den Ton beim Abspielen
//! in kleinen Stuecken (`pcm.rs`), damit auch lange Clips wenig Speicher
//! brauchen. Der Editor-Export dekodiert nur den gebrauchten Bereich
//! [in_secs, out_secs): der Reader springt an den Anfang des Bereichs und
//! liest nur so weit wie noetig, statt die ganze Spur vorab zu laden.

use super::mf_reader::wide;
use super::prelude::*;
use super::AUDIO_STREAM;

pub(crate) struct PcmInfo {
    /// Shared so the audio output can keep the bytes alive until its device is
    /// fully closed (and switching tracks/mute does not copy megabytes).
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    /// False when the decoded range is effectively silent.
    #[allow(dead_code)]
    pub(crate) has_signal: bool,
}

/// Enumerates the real stream indices of all audio streams in the file.
pub(super) unsafe fn audio_stream_indices(reader: &IMFSourceReader) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 0..32u32 {
        let Ok(mt) = reader.GetNativeMediaType(i, 0) else {
            continue;
        };
        if mt
            .GetGUID(&MF_MT_MAJOR_TYPE)
            .map(|g| g == MFMediaType_Audio)
            .unwrap_or(false)
        {
            out.push(i);
        }
    }
    // MF_SOURCE_READER_FIRST_AUDIO_STREAM is also accepted and is the only
    // index some source readers report when the numeric indices are absent.
    if out.is_empty() && reader.GetNativeMediaType(AUDIO_STREAM, 0).is_ok() {
        out.push(AUDIO_STREAM);
    }
    out
}

/// Decodes only the audio range `[start_secs, end_secs)` of every audio
/// stream (for example game sound and microphone) in file order. Tracks that
/// cannot be decoded are skipped. The returned bytes start at `start_secs`.
pub(crate) unsafe fn load_audio_range(
    path: &Path,
    start_secs: f64,
    end_secs: f64,
) -> Vec<PcmInfo> {
    let url = wide(&path.to_string_lossy());
    let Ok(reader) = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None) else {
        return Vec::new();
    };
    let indices = audio_stream_indices(&reader);
    drop(reader);
    let mut out = Vec::new();
    for idx in indices {
        if let Some(pcm) = load_audio_range_stream(path, idx, start_secs, end_secs) {
            out.push(pcm);
        }
    }
    out
}

/// Decodes one audio stream to 16-bit PCM, limited to `[start_secs, end_secs)`.
/// The stream is positioned at the range start when it can seek; samples are
/// trimmed by their timestamps so audio and video stay aligned.
unsafe fn load_audio_range_stream(
    path: &Path,
    stream: u32,
    start_secs: f64,
    end_secs: f64,
) -> Option<PcmInfo> {
    let start_secs = if start_secs.is_finite() {
        start_secs.max(0.0)
    } else {
        0.0
    };
    let end_secs = if end_secs.is_finite() {
        end_secs.max(start_secs)
    } else {
        start_secs
    };
    if end_secs <= start_secs {
        return None;
    }
    let url = wide(&path.to_string_lossy());
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None).ok()?;
    if reader.GetNativeMediaType(stream, 0).is_err() {
        return None;
    }
    // The source reader selects only the first audio stream by default.
    // Explicitly select this stream, otherwise the second track (microphone)
    // yields no samples.
    let _ = reader.SetStreamSelection(stream, true);
    let mut configured = false;
    if let Ok(mt) = MFCreateMediaType() {
        let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
        let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000);
        if reader.SetCurrentMediaType(stream, None, &mt).is_ok() {
            configured = true;
        }
    }
    if !configured {
        if let Ok(mt) = MFCreateMediaType() {
            let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
            let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
            if reader.SetCurrentMediaType(stream, None, &mt).is_ok() {
                configured = true;
            }
        }
    }
    if !configured {
        log::warn("Player: PCM audio format could not be set; audio off.");
        return None;
    }
    let cur = reader.GetCurrentMediaType(stream).ok()?;
    let channels = cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2);
    let sample_rate = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48000);
    let bits = cur.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16);
    if bits != 16 || (channels != 1 && channels != 2) {
        log::warn(&format!(
            "Player: audio format {bits} bit, {channels} channel(s) not supported; audio off."
        ));
        return None;
    }
    let block_align = channels as usize * 2;

    // Position the reader at the range start. If the stream cannot seek, the
    // decode starts at 0 and the leading samples are dropped by timestamp.
    if start_secs > 0.0 {
        let pts = (start_secs * 10_000_000.0).round() as i64;
        let pv = PROPVARIANT::from(pts);
        if reader
            .SetCurrentPosition(&GUID::from_u128(0), &pv)
            .is_err()
        {
            log::warn("Editor: audio stream could not seek; decoding from the start.");
        } else {
            let _ = reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32);
        }
    }

    let rate = sample_rate as f64;
    let start_frame = (start_secs * rate).round().max(0.0) as i64;
    let end_frame = (end_secs * rate).round().max(start_frame as f64) as i64;
    let mut bytes: Vec<u8> = Vec::with_capacity(
        (((end_frame - start_frame).max(0) as usize) * block_align).min(64 * 1024 * 1024),
    );
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        if reader
            .ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
            .is_err()
        {
            break;
        }
        if let Some(sample) = sample {
            if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len = 0u32;
                if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() && !ptr.is_null() {
                    let slice = std::slice::from_raw_parts(ptr, cur_len as usize);
                    let n = slice.len() - (slice.len() % block_align);
                    let frames = (n / block_align) as i64;
                    let s0 = (ts as f64 * rate / 10_000_000.0).round() as i64;
                    let s1 = s0 + frames;
                    let lo = s0.max(start_frame);
                    let hi = s1.min(end_frame);
                    if hi > lo {
                        let from = ((lo - s0) as usize) * block_align;
                        let to = ((hi - s0) as usize) * block_align;
                        bytes.extend_from_slice(&slice[from..to]);
                    }
                    let _ = buffer.Unlock();
                    if s1 >= end_frame {
                        break;
                    }
                }
            }
        }
        if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            break;
        }
    }
    if bytes.is_empty() {
        return None;
    }
    // Cheap peak check over the decoded PCM: a silent AAC track (peak ~0)
    // counts as "no audio".
    let mut peak: i32 = 0;
    for pair in bytes.chunks_exact(2) {
        let v = i16::from_le_bytes([pair[0], pair[1]]) as i32;
        let a = v.abs();
        if a > peak {
            peak = a;
        }
    }
    let has_signal = peak as f32 / 32768.0 > 0.0005;
    Some(PcmInfo {
        bytes: Arc::from(bytes),
        channels: channels as u16,
        sample_rate,
        has_signal,
    })
}
