//! Tonausgabe ueber winmm waveOut mit kleinen, festen Puffern.
//!
//! The player streams the PCM data: at most `AUDIO_BUFFERS` small buffers are
//! queued in the audio device. Each finished buffer is refilled with newly
//! decoded PCM, so memory stays the same for a 20-second clip and for a
//! 30-minute recording. The playback level is applied while copying: every
//! sample is scaled by the current gain (0 = digital silence, 1 = unchanged).

use super::prelude::*;
use super::volume::scale_pcm_i16;

/// Header flags from mmeapi.h.
const WHDR_PREPARED: u32 = 0x0000_0002;

/// WAVERR_STILLPLAYING: the buffer is still queued in the audio device.
const WAVERR_STILLPLAYING: u32 = 33;
/// WHDR_INQUEUE flag in WAVEHDR.dwFlags.
const WHDR_INQUEUE: u32 = 0x10;

/// Audio buffers queued at most (0.25 s each = 1.5 s of audio in total).
pub(super) const AUDIO_BUFFERS: usize = 6;
/// Bytes per audio buffer: 0.25 s of 48 kHz 16-bit stereo = 48,000 bytes.
pub(super) const AUDIO_CHUNK_BYTES: usize = 48_000;

pub(super) struct WaveOut {
    handle: HWAVEOUT,
    bufs: Vec<Vec<u8>>,
    headers: Vec<Box<WAVEHDR>>,
    /// Next buffer index to try when writing.
    next: usize,
    chunk_bytes: usize,
}

impl WaveOut {
    pub(super) unsafe fn new(channels: u16, sample_rate: u32) -> Result<Self> {
        let block_align = channels * 2;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut handle = HWAVEOUT::default();
        let res = waveOutOpen(
            Some(&mut handle),
            WAVE_MAPPER,
            &fmt as *const WAVEFORMATEX,
            0,
            0,
            CALLBACK_NULL,
        );
        if res != 0 {
            return Err(anyhow!("waveOutOpen failed: {res}"));
        }
        let chunk = ((AUDIO_CHUNK_BYTES / block_align as usize).max(1)) * block_align as usize;
        let mut bufs: Vec<Vec<u8>> = Vec::with_capacity(AUDIO_BUFFERS);
        let mut headers: Vec<Box<WAVEHDR>> = Vec::with_capacity(AUDIO_BUFFERS);
        for _ in 0..AUDIO_BUFFERS {
            let mut b = vec![0u8; chunk];
            let mut hdr = Box::new(WAVEHDR {
                lpData: PSTR(b.as_mut_ptr()),
                dwBufferLength: chunk as u32,
                dwBytesRecorded: 0,
                dwUser: 0,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: std::ptr::null_mut(),
                reserved: 0,
            });
            let r = waveOutPrepareHeader(handle, &mut *hdr, size_of::<WAVEHDR>() as u32);
            if r != 0 {
                let _ = waveOutClose(handle);
                return Err(anyhow!("waveOutPrepareHeader failed: {r}"));
            }
            headers.push(hdr);
            bufs.push(b);
        }
        Ok(Self {
            handle,
            bufs,
            headers,
            next: 0,
            chunk_bytes: chunk,
        })
    }

    /// Total bytes of the audio buffers held in memory.
    pub(super) fn buffer_bytes(&self) -> usize {
        self.bufs.iter().map(|b| b.len()).sum()
    }

    /// Number of buffers that are not queued in the device right now.
    pub(super) fn free_slots(&self) -> usize {
        self.headers
            .iter()
            .filter(|h| h.dwFlags & WHDR_INQUEUE == 0)
            .count()
    }

    /// Copies PCM with `gain` (0..=1) applied into the next free buffer and
    /// queues it. False when no buffer is free, the data is empty or the
    /// device rejects it.
    pub(super) unsafe fn write_chunk(&mut self, data: &[u8], gain: f32) -> bool {
        if data.is_empty() || data.len() > self.chunk_bytes {
            return false;
        }
        let start = self.next % AUDIO_BUFFERS;
        for k in 0..AUDIO_BUFFERS {
            let i = (start + k) % AUDIO_BUFFERS;
            if self.headers[i].dwFlags & WHDR_INQUEUE != 0 {
                continue;
            }
            let hdr = &mut *self.headers[i];
            if hdr.dwBufferLength as usize != data.len() {
                if hdr.dwFlags & WHDR_PREPARED != 0 {
                    let r = waveOutUnprepareHeader(self.handle, hdr, size_of::<WAVEHDR>() as u32);
                    if r == WAVERR_STILLPLAYING {
                        continue;
                    }
                }
                hdr.dwBufferLength = data.len() as u32;
                if waveOutPrepareHeader(self.handle, hdr, size_of::<WAVEHDR>() as u32) != 0 {
                    return false;
                }
            }
            scale_pcm_i16(data, &mut self.bufs[i][..data.len()], gain);
            if waveOutWrite(self.handle, hdr, size_of::<WAVEHDR>() as u32) != 0 {
                return false;
            }
            self.next = (i + 1) % AUDIO_BUFFERS;
            return true;
        }
        false
    }

    /// Stops playback and returns all buffers (they stay prepared for reuse).
    pub(super) unsafe fn reset(&mut self) {
        let _ = waveOutReset(self.handle);
        self.next = 0;
    }

    pub(super) unsafe fn pause(&mut self) {
        let _ = waveOutPause(self.handle);
    }

    pub(super) unsafe fn stop(&mut self) {
        let _ = waveOutReset(self.handle);
        self.next = 0;
    }

    /// Stops the device, waits until every buffer is returned and unprepared
    /// and only then closes the handle.
    unsafe fn release(&mut self) {
        for attempt in 0..40 {
            let _ = waveOutReset(self.handle);
            let mut busy = 0usize;
            for h in self.headers.iter_mut() {
                if h.dwFlags & WHDR_PREPARED == 0 {
                    continue;
                }
                let r = waveOutUnprepareHeader(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
                if r == WAVERR_STILLPLAYING {
                    busy += 1;
                }
            }
            if busy == 0 {
                break;
            }
            if attempt == 39 {
                log::warn(&format!(
                    "Player: {busy} audio buffer(s) were still in the audio device when the player closed."
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let r = waveOutClose(self.handle);
        if r != 0 {
            log::warn(&format!("Player: waveOutClose failed (code {r})."));
        }
    }
}

impl Drop for WaveOut {
    fn drop(&mut self) {
        unsafe {
            self.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk is a whole number of 4-byte stereo blocks and the queue stays
    /// small: 6 buffers x 0.25 s = 1.5 s of audio, independent of clip length.
    #[test]
    fn audio_queue_is_small_and_block_aligned() {
        let block = 4usize;
        let chunk = ((AUDIO_CHUNK_BYTES / block).max(1)) * block;
        assert_eq!(chunk, 48_000);
        assert_eq!(chunk % block, 0);
        assert!(AUDIO_CHUNK_BYTES <= 64 * 1024);
        assert_eq!(AUDIO_BUFFERS * chunk, 288_000);
    }
}
