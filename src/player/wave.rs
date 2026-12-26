//! Tonausgabe ueber winmm waveOut mit gleitender Verstaerkung.
//!
//! Statt den ganzen Clip auf einmal einzureihen, haelt `WaveOut` einen
//! kleinen Pool von 50-ms-Puffern. `pump` kopiert die naechsten Chunks mit
//! dem aktuellen Gain in diese Puffer und reiht sie ein. Ein Pegelwechsel
//! wirkt dadurch ohne Neustart der Wiedergabe innerhalb von etwa 120 ms
//! (die schon eingereihten Chunks laufen noch mit dem alten Gain).

use super::audio::PcmInfo;
use super::prelude::*;
use super::volume::scale_pcm_i16;

/// Header flags from mmeapi.h.
const WHDR_DONE: u32 = 0x0000_0001;
const WHDR_PREPARED: u32 = 0x0000_0002;

/// Number of small output buffers in the pool.
const POOL: usize = 4;
/// Chunk length in seconds (50 ms).
const CHUNK_SECS: f64 = 0.05;
/// Audio is queued this far ahead of the playback clock.
const LEAD_SECS: f64 = 0.12;

pub(super) struct WaveOut {
    handle: HWAVEOUT,
    headers: Vec<Box<WAVEHDR>>,
    /// One scratch buffer per header, each `chunk_bytes` long.
    buffers: Vec<Vec<u8>>,
    chunk_bytes: usize,
    block_align: usize,
    sample_rate: u32,
    /// Local part position (seconds) where the current run started.
    run_start_pos: f64,
    run_start: Option<Instant>,
    /// Next byte offset in the PCM buffer that has not been queued yet.
    next_byte: usize,
    paused: bool,
}

impl WaveOut {
    pub(super) unsafe fn new(pcm: &PcmInfo) -> Result<Self> {
        let block_align = pcm.channels as usize * 2;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: pcm.channels,
            nSamplesPerSec: pcm.sample_rate,
            nAvgBytesPerSec: pcm.sample_rate * block_align as u32,
            nBlockAlign: block_align as u16,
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
        let byte_rate = pcm.sample_rate as f64 * block_align as f64;
        let chunk = ((byte_rate * CHUNK_SECS) as usize).max(block_align);
        let chunk_bytes = (chunk + block_align - 1) / block_align * block_align;
        let mut buffers: Vec<Vec<u8>> = (0..POOL).map(|_| vec![0u8; chunk_bytes]).collect();
        let mut headers: Vec<Box<WAVEHDR>> = Vec::with_capacity(POOL);
        for b in buffers.iter_mut() {
            headers.push(Box::new(WAVEHDR {
                lpData: PSTR(b.as_mut_ptr()),
                dwBufferLength: 0,
                dwBytesRecorded: 0,
                dwUser: 0,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: std::ptr::null_mut(),
                reserved: 0,
            }));
        }
        Ok(Self {
            handle,
            headers,
            buffers,
            chunk_bytes,
            block_align,
            sample_rate: pcm.sample_rate,
            run_start_pos: 0.0,
            run_start: None,
            next_byte: 0,
            paused: false,
        })
    }

    /// Starts playback at `pos_secs` with `gain` (0..=1) applied to the
    /// samples. Resets the previous queue and fills the first chunks.
    pub(super) unsafe fn play_from(&mut self, pcm: &[u8], pos_secs: f64, gain: f32) {
        let _ = waveOutReset(self.handle);
        let byte_rate = self.sample_rate as f64 * self.block_align as f64;
        let mut byte_pos = (pos_secs.max(0.0) * byte_rate) as usize;
        byte_pos -= byte_pos % self.block_align;
        let byte_pos = byte_pos.min(pcm.len());
        self.next_byte = byte_pos;
        self.run_start_pos = byte_pos as f64 / byte_rate.max(1.0);
        self.run_start = Some(Instant::now());
        self.paused = false;
        self.pump(pcm, gain);
    }

    /// Applies `gain` to all samples copied into the output queue. Safe to
    /// call often: it only does work when the queue is behind the clock.
    pub(super) unsafe fn pump(&mut self, pcm: &[u8], gain: f32) {
        let Some(start) = self.run_start else {
            return;
        };
        if self.paused || self.next_byte >= pcm.len() {
            return;
        }
        let byte_rate = self.sample_rate as f64 * self.block_align as f64;
        let played_bytes = (self.run_start_pos + start.elapsed().as_secs_f64()) * byte_rate;
        let target = played_bytes.max(0.0) as usize + (LEAD_SECS * byte_rate) as usize;
        for _ in 0..self.headers.len() {
            if self.next_byte >= pcm.len() || self.next_byte >= target {
                break;
            }
            let slot = self.headers.iter().position(|h| {
                let flags = h.dwFlags;
                flags & WHDR_PREPARED == 0 || flags & WHDR_DONE != 0
            });
            let Some(slot) = slot else {
                break;
            };
            let len = self.chunk_bytes.min(pcm.len() - self.next_byte);
            let len = len - (len % self.block_align);
            if len == 0 {
                break;
            }
            let src = &pcm[self.next_byte..self.next_byte + len];
            scale_pcm_i16(src, &mut self.buffers[slot], gain);
            let ptr = self.buffers[slot].as_mut_ptr();
            let h = &mut *self.headers[slot];
            if h.dwFlags & WHDR_PREPARED != 0 {
                let _ = waveOutUnprepareHeader(self.handle, h, size_of::<WAVEHDR>() as u32);
            }
            h.dwFlags = 0;
            h.lpData = PSTR(ptr);
            h.dwBufferLength = len as u32;
            if waveOutPrepareHeader(self.handle, h, size_of::<WAVEHDR>() as u32) != 0 {
                break;
            }
            if waveOutWrite(self.handle, h, size_of::<WAVEHDR>() as u32) != 0 {
                let _ = waveOutUnprepareHeader(self.handle, h, size_of::<WAVEHDR>() as u32);
                break;
            }
            self.next_byte += len;
        }
    }

    pub(super) unsafe fn pause(&mut self) {
        let _ = waveOutPause(self.handle);
        self.paused = true;
    }

    pub(super) unsafe fn stop(&mut self) {
        let _ = waveOutReset(self.handle);
        self.run_start = None;
        self.paused = false;
    }
}

impl Drop for WaveOut {
    fn drop(&mut self) {
        unsafe {
            let _ = waveOutReset(self.handle);
            for h in self.headers.iter_mut() {
                if h.dwFlags & WHDR_PREPARED != 0 {
                    let _ = waveOutUnprepareHeader(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
                }
            }
            let _ = waveOutClose(self.handle);
        }
    }
}
