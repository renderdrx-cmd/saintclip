//! Streaming PCM decoding for the player.
//!
//! Instead of decoding a whole audio track into memory when the player opens,
//! one audio stream is decoded on demand in small chunks while it plays. The
//! player therefore keeps only a few hundred KB of PCM, also for 30-minute
//! recordings.

use super::audio::audio_stream_indices;
use super::mf_reader::wide;
use super::prelude::*;

/// Audio stream indices of a file. Metadata only, nothing is decoded.
pub(super) unsafe fn list_audio_streams(path: &Path) -> Vec<u32> {
    let url = wide(&path.to_string_lossy());
    let Ok(reader) = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None) else {
        return Vec::new();
    };
    audio_stream_indices(&reader)
}

/// One audio stream of the file, decoded to 16-bit PCM in small pieces.
pub(super) struct PcmReader {
    reader: IMFSourceReader,
    stream: u32,
    pub(super) channels: u16,
    pub(super) sample_rate: u32,
    block_align: usize,
    /// Decoded bytes of the current sample that were not handed out yet.
    pending: Vec<u8>,
    pending_off: usize,
    eos: bool,
}

impl PcmReader {
    /// Opens one audio stream for PCM output (16 bit). `None` when the stream
    /// cannot be decoded (the player then plays without sound).
    pub(super) unsafe fn open(path: &Path, stream: u32) -> Option<Self> {
        let url = wide(&path.to_string_lossy());
        let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None).ok()?;
        if reader.GetNativeMediaType(stream, 0).is_err() {
            return None;
        }
        // The source reader selects only the first audio stream by default.
        // Select this stream explicitly, otherwise the second track (microphone)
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
        Some(Self {
            reader,
            stream,
            channels: channels as u16,
            sample_rate,
            block_align: channels as usize * 2,
            pending: Vec::new(),
            pending_off: 0,
            eos: false,
        })
    }

    /// Moves the reader to `secs` (from the start of the file) and drops all
    /// decoded data. False when the stream cannot seek.
    pub(super) unsafe fn seek(&mut self, secs: f64) -> bool {
        let pts = (secs.max(0.0) * 10_000_000.0).round() as i64;
        let pv = PROPVARIANT::from(pts);
        if self
            .reader
            .SetCurrentPosition(&GUID::from_u128(0), &pv)
            .is_err()
        {
            return false;
        }
        let _ = self.reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32);
        self.pending.clear();
        self.pending_off = 0;
        self.eos = false;
        true
    }

    /// Decodes up to `buf.len()` bytes (whole blocks) from the current
    /// position. Returns the number of bytes written; 0 means end of stream.
    pub(super) unsafe fn read_into(&mut self, buf: &mut [u8]) -> usize {
        let mut written = 0usize;
        while written + self.block_align <= buf.len() {
            if self.pending_off >= self.pending.len() {
                if self.eos {
                    break;
                }
                // Fetch the next decoded sample.
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                if self
                    .reader
                    .ReadSample(self.stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
                    .is_err()
                {
                    self.eos = true;
                    break;
                }
                self.pending.clear();
                self.pending_off = 0;
                if let Some(sample) = sample {
                    if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
                        let mut ptr: *mut u8 = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() && !ptr.is_null() {
                            let slice = std::slice::from_raw_parts(ptr, cur_len as usize);
                            self.pending.extend_from_slice(slice);
                            let _ = buffer.Unlock();
                        }
                    }
                }
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    self.eos = true;
                }
                if self.pending.is_empty() {
                    if self.eos {
                        break;
                    }
                    continue; // stream tick without a sample: read on
                }
            }
            let avail = self.pending.len() - self.pending_off;
            let room = buf.len() - written;
            let n = avail.min(room);
            let n = n - (n % self.block_align);
            if n == 0 {
                break;
            }
            buf[written..written + n]
                .copy_from_slice(&self.pending[self.pending_off..self.pending_off + n]);
            written += n;
            self.pending_off += n;
        }
        written
    }

    /// Decodes at most `max_bytes` from the current position and returns the
    /// peak level (0.0..1.0). Used to tell a silent track from a real one
    /// after opening; playback always seeks first, so the position after this
    /// call does not matter.
    pub(super) unsafe fn peak_prefix(&mut self, max_bytes: usize, scratch: &mut [u8]) -> f32 {
        let mut peak: i32 = 0;
        let mut left = max_bytes;
        while left >= self.block_align {
            let want = left.min(scratch.len());
            let want = want - (want % self.block_align);
            if want == 0 {
                break;
            }
            let n = self.read_into(&mut scratch[..want]);
            if n == 0 {
                break;
            }
            for pair in scratch[..n].chunks_exact(2) {
                let v = i16::from_le_bytes([pair[0], pair[1]]) as i32;
                let a = v.abs();
                if a > peak {
                    peak = a;
                }
            }
            left -= n;
        }
        peak as f32 / 32768.0
    }
}
