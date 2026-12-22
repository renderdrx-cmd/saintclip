//! Audiospur vorab nach PCM dekodieren.

use super::mf_reader::wide;
use super::prelude::*;
use super::AUDIO_STREAM;

pub(crate) struct PcmInfo {
    pub(crate) bytes: Vec<u8>,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    /// Chunk-Groesse in Bytes (10tel-Sekunde, Vielfaches von BlockAlign).
    pub(crate) chunk_bytes: usize,
    /// False when the decoded track is effectively silent.
    pub(crate) has_signal: bool,
}

/// Dekodiert die Audiospur einmalig nach PCM 16 Bit. Fehler ergeben `None`
/// (Wiedergabe laeuft dann ohne Ton weiter).
pub(crate) unsafe fn load_audio(path: &Path) -> Option<PcmInfo> {
    let url = wide(&path.to_string_lossy());
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None).ok()?;
    if reader.GetNativeMediaType(AUDIO_STREAM, 0).is_err() {
        return None;
    }
    let mut configured = false;
    if let Ok(mt) = MFCreateMediaType() {
        let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
        let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000);
        if reader.SetCurrentMediaType(AUDIO_STREAM, None, &mt).is_ok() {
            configured = true;
        }
    }
    if !configured {
        if let Ok(mt) = MFCreateMediaType() {
            let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
            let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
            if reader.SetCurrentMediaType(AUDIO_STREAM, None, &mt).is_ok() {
                configured = true;
            }
        }
    }
    if !configured {
        log::warn("Player: PCM audio format could not be set; audio off.");
        return None;
    }
    let cur = reader.GetCurrentMediaType(AUDIO_STREAM).ok()?;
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
            .ReadSample(AUDIO_STREAM, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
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
        bytes,
        channels: channels as u16,
        sample_rate,
        chunk_bytes,
        has_signal,
    })
}
