//! Befehlsverarbeitung und Wiedergabeschleife des Player-Threads.

use super::frame::read_video_frame;
use super::prelude::*;
use super::types::Cmd;
use super::worker::{Flow, Worker};
use super::PlayerFrame;

impl Worker {
    pub(crate) fn handle_cmd(&mut self, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Shutdown => return Flow::Quit,
            Cmd::Play => {
                if self.playing {
                    return Flow::Continue;
                }
                let pos = if self.finished { 0.0 } else { self.current_pos() };
                match self.start_at(pos, true) {
                    Ok(()) => return Flow::Restart,
                    Err(e) => self.set_error(format!("{e:#}")),
                }
                return Flow::Continue;
            }
            Cmd::Pause => {
                self.pause();
                return Flow::Continue;
            }
            Cmd::Toggle => {
                if self.playing {
                    self.pause();
                    return Flow::Continue;
                }
                let pos = if self.finished { 0.0 } else { self.current_pos() };
                match self.start_at(pos, true) {
                    Ok(()) => return Flow::Restart,
                    Err(e) => self.set_error(format!("{e:#}")),
                }
                return Flow::Continue;
            }
            Cmd::Seek(frac) => {
                let target = frac as f64 * self.duration;
                let want_play = self.playing;
                match self.start_at(target, want_play) {
                    Ok(()) => return Flow::Restart,
                    Err(e) => self.set_error(format!("{e:#}")),
                }
                return Flow::Continue;
            }
            Cmd::SetVolume(level) => {
                let before = self.volume.gain();
                if !self.volume.set_level(level) {
                    return Flow::Continue;
                }
                self.on_gain_changed(before);
                self.sync_shared();
            }
            Cmd::ToggleMute => {
                let before = self.volume.gain();
                self.volume.toggle_mute();
                self.on_gain_changed(before);
                self.sync_shared();
            }
            Cmd::SetAudioTrack(track) => {
                self.switch_audio_track(track);
            }
        }
        Flow::Continue
    }

    /// Applies a gain change to the running output. Mute/0 stops the output
    /// right away; going audible again (or moving from 0) restarts the audio
    /// at the current playback position with the new gain. Other changes are
    /// picked up by `pump_audio` with the next queued chunks.
    pub(crate) fn on_gain_changed(&mut self, before_gain: f32) {
        let gain = self.volume.gain();
        if (gain - before_gain).abs() < 1e-6 {
            return;
        }
        if gain <= 0.0 {
            if let Some(w) = self.wave.as_mut() {
                unsafe { w.stop() };
            }
        } else if before_gain <= 0.0 {
            if self.playing && !self.finished {
                let pos_now = self.current_pos();
                let local = (pos_now - self.session_offset).max(0.0);
                let track = self.active_track();
                let bytes = self
                    .pcms
                    .get(track)
                    .filter(|p| p.has_signal)
                    .map(|p| p.bytes.as_slice());
                if let (Some(w), Some(bytes)) = (self.wave.as_mut(), bytes) {
                    unsafe { w.play_from(bytes, local, gain) };
                }
            }
        } else {
            self.pump_audio();
        }
    }

    pub(crate) fn run(&mut self, rx: Receiver<Cmd>) {
        loop {
            if !self.playing || self.finished {
                // Pause: blockierend auf den naechsten Befehl warten (kein Polling).
                match rx.recv() {
                    Ok(cmd) => match self.handle_cmd(cmd) {
                        Flow::Quit => break,
                        Flow::Continue | Flow::Restart => continue,
                    },
                    Err(_) => break,
                }
            }
            // Laufende Wiedergabe: zuerst anstehende Befehle abarbeiten.
            let mut restart = false;
            loop {
                match rx.try_recv() {
                    Ok(cmd) => match self.handle_cmd(cmd) {
                        Flow::Quit => return,
                        Flow::Restart => {
                            restart = true;
                            break;
                        }
                        Flow::Continue => {}
                    },
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            }
            if restart {
                continue;
            }
            if !self.playing || self.finished {
                continue;
            }
            // Keep the audio queue filled (also applies a changed gain).
            self.pump_audio();

            // Naechstes Videobild dekodieren.
            let next = match unsafe { read_video_frame(&self.reader, self.vw, self.vh) } {
                Ok(v) => v,
                Err(e) => {
                    self.set_error(format!("{e:#}"));
                    continue;
                }
            };
            let Some((ts, bgra)) = next else {
                match self.advance_part() {
                    Ok(true) => continue,
                    Ok(false) => {
                        self.finish();
                        continue;
                    }
                    Err(e) => {
                        self.set_error(format!("{e:#}"));
                        continue;
                    }
                }
            };
            let rel_secs = ((ts - self.origin_pts).max(0) as f64) / 10_000_000.0;
            let global_secs = self.session_offset + rel_secs;
            let clock = self.clock_start.unwrap_or_else(Instant::now);
            let due = clock
                + Duration::from_secs_f64((global_secs - self.pos_at_clock).max(0.0));

            // Bis zum Anzeigezeitpunkt warten, dabei Befehle annehmen.
            let mut skip_frame = false;
            loop {
                let now = Instant::now();
                if now >= due {
                    break;
                }
                let remaining = due - now;
                let wait = remaining.min(Duration::from_millis(25));
                match rx.recv_timeout(wait) {
                    Ok(cmd) => match self.handle_cmd(cmd) {
                        Flow::Quit => return,
                        Flow::Restart => {
                            skip_frame = true;
                            break;
                        }
                        Flow::Continue => {
                            if !self.playing || self.finished {
                                skip_frame = true;
                                break;
                            }
                            self.pump_audio();
                        }
                    },
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        self.pump_audio();
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if skip_frame {
                continue;
            }
            if self.current_pos() >= self.duration && self.duration > 0.0 {
                self.finish();
                continue;
            }
            self.publish(PlayerFrame {
                seq: 0,
                width: self.vw,
                height: self.vh,
                bgra,
            });
            if let Ok(mut s) = self.shared.lock() {
                s.pos_at_clock = self.pos_at_clock;
                s.clock_start = self.clock_start;
            }
        }
    }
}
