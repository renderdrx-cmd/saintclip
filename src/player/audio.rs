//! Audiospur vorab nach PCM dekodieren (Editor-Export).
//!
//! Der Player benutzt diesen Weg nicht mehr: er dekodiert den Ton beim
//! Abspielen in kleinen Stuecken (`pcm.rs`), damit auch lange Clips wenig
//! Speicher brauchen.

use super::mf_reader::wide;
use super::prelude::*;
use super::AUDIO_STREAM;

pub(crate) struct PcmInfo {
    /// Shared so the audio output can keep the bytes alive until its device is
    /// fully closed (and switching tracks/mute does not copy megabytes).
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    /// Chunk-Groesse in Bytes (10tel-Sekunde, Vielfaches von BlockAlign).
    #[allow(dead_code)]
    pub(crate) chunk_bytes: usize,
    /// False when the decoded track is effectively silent.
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

/// Decodes all audio streams (for example game sound and microphone) in
/// file order. Tracks that cannot be decoded are skipped.
pub(crate) unsafe fn load_all_audio(path: &Path) -> Vec<PcmInfo> {
    let url = wide(&path.to_string_lossy());
    let Ok(reader) = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None) else {
        return Vec::new();
    };
    let indices = audio_stream_indices(&reader);
    drop(reader);
    let mut out = Vec::new();
    for idx in indices {
        if let Some(pcm) = load_audio_stream(path, idx) {
            out.push(pcm);
        }
    }
    out
}

/// Dekodiert eine Audiospur einmalig nach PCM 16 Bit. Fehler ergeben `None`
/// (Wiedergabe laeuft dann ohne Ton weiter).
unsafe fn load_audio_stream(path: &Path, stream: u32) -> Option<PcmInfo> {
    let url = wide(&path.to_string_lossy());
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None).ok()?;
    if reader.GetNativeMediaType(stream, 0).is_err() {
        return None;
    }
    // The source reader selects only the first audio stream by default.
    // Explicitly select this stream, otherwise the second track (microphone)
    // yields no samples and the player sees only one audio track.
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
    let mut bytes: Vec<u8> = Vec::new();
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
                    bytes.extend_from_slice(slice);
                    let _ = buffer.Unlock();
                }
            }
        } else if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            break;
        }
    }
    let block_align = channels as usize * 2;
    let usable = bytes.len() - (bytes.len() % block_align);
    bytes.truncate(usable);
    if bytes.is_empty() {
        return None;
    }
    let chunk_bytes = ((sample_rate as usize * block_align) / 10).max(block_align);
    let chunk_bytes = chunk_bytes - (chunk_bytes % block_align);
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
        chunk_bytes,
        has_signal,
    })
}
