//! Tonausgabe ueber winmm waveOut.

use super::audio::PcmInfo;
use super::prelude::*;

/// WAVERR_STILLPLAYING: the buffer is still queued in the audio device.
const WAVERR_STILLPLAYING: u32 = 33;
/// WHDR_PREPARED flag in WAVEHDR.dwFlags.
const WHDR_PREPARED: u32 = 0x2;

pub(super) struct WaveOut {
    handle: HWAVEOUT,
    headers: Vec<Box<WAVEHDR>>,
    chunk_bytes: usize,
    channels: u16,
    sample_rate: u32,
    /// Owns the PCM bytes the prepared headers point into. Kept alive until
    /// after waveOutReset/unprepare/close, so the audio driver thread never
    /// reads freed memory during teardown.
    _pcm: Arc<[u8]>,
}

impl WaveOut {
    pub(super) unsafe fn new(pcm: &PcmInfo) -> Result<Self> {
        let block_align = pcm.channels * 2;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: pcm.channels,
            nSamplesPerSec: pcm.sample_rate,
            nAvgBytesPerSec: pcm.sample_rate * block_align as u32,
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
        let chunk = pcm.chunk_bytes.max(block_align as usize);
        let total = pcm.bytes.len();
        let n = (total + chunk - 1) / chunk;
        let mut headers: Vec<Box<WAVEHDR>> = Vec::with_capacity(n);
        let base = pcm.bytes.as_ptr();
        for i in 0..n {
            let off = i * chunk;
            let len = chunk.min(total - off);
            let ptr = base.add(off) as *mut u8;
            let mut hdr = Box::new(WAVEHDR {
                lpData: windows::core::PSTR(ptr),
                dwBufferLength: len as u32,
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
        }
        Ok(Self {
            handle,
            headers,
            chunk_bytes: chunk,
            channels: pcm.channels,
            sample_rate: pcm.sample_rate,
            _pcm: pcm.bytes.clone(),
        })
    }

    /// Stops the device, waits until every buffer is returned, unprepared and
    /// only then closes the handle. The PCM bytes stay alive (`_pcm`) until
    /// this whole sequence is done.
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

    /// Setzt die Wiedergabe an `pos_secs` zurueck und reiht alle restlichen
    /// Chunks ein. `pcm` bleibt dabei im Besitz des Workers (nur Zeiger).
    pub(super) unsafe fn play_from(&mut self, pcm: &[u8], pos_secs: f64) {
        let _ = waveOutReset(self.handle);
        let block = self.channels as usize * 2;
        let chunk = self.chunk_bytes.max(1);
        let mut byte_pos = (pos_secs.max(0.0) * self.sample_rate as f64 * block as f64) as usize;
        byte_pos = byte_pos - (byte_pos % block);
        if byte_pos >= pcm.len() {
            return;
        }
        let idx = (byte_pos / chunk).min(self.headers.len());
        // Ersten Chunk exakt bei byte_pos beginnen lassen (kein 0,1-s-Raster),
        // damit der Ton nach dem Springen synchron zum Bild bleibt.
        if let Some(h) = self.headers.get_mut(idx) {
            let off = byte_pos - idx * chunk;
            if off > 0 {
                let end = (idx * chunk + chunk).min(pcm.len());
                let _ = waveOutUnprepareHeader(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
                h.lpData = PSTR(pcm.as_ptr().add(byte_pos) as *mut u8);
                h.dwBufferLength = (end - byte_pos) as u32;
                let _ = waveOutPrepareHeader(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
            }
        }
        for h in self.headers.iter_mut().skip(idx) {
            let len = h.dwBufferLength;
            if len == 0 {
                continue;
            }
            let _ = waveOutWrite(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
        }
    }

    pub(super) unsafe fn pause(&self) {
        let _ = waveOutPause(self.handle);
    }

    pub(super) unsafe fn stop(&self) {
        let _ = waveOutReset(self.handle);
    }
}

impl Drop for WaveOut {
    fn drop(&mut self) {
        unsafe {
            self.release();
        }
    }
}
