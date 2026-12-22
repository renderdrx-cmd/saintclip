//! Discord Rich Presence over the local Discord IPC named pipe only.
//!
//! No network, no login, no other server. The application ID lives in
//! `DISCORD_APP_ID`; while it is empty the feature is off and the switch in
//! the settings is disabled. When it is set the switch is active (default on). Connecting and writing happen on one worker
//! thread that sleeps on a channel receive (no busy loop). When Discord is not
//! running it retries every 30 seconds.

use serde_json::{json, Value};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Discord application ID of the "saintclip" Discord app. Empty = feature not
/// configured (switch stays off/disabled).
pub const DISCORD_APP_ID: &str = "1584931043352256564";

pub const DETAILS: &str = "Clipping with saintclip";
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

pub fn app_id_configured() -> bool {
    !DISCORD_APP_ID.trim().is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordStatus {
    Off,
    NotRunning,
    Connected,
}

/// Status line in Settings -> App.
pub fn status_text(configured: bool, enabled: bool, status: DiscordStatus) -> String {
    if !configured || !enabled {
        return "Discord: off".to_string();
    }
    match status {
        DiscordStatus::Connected => "Discord: connected".to_string(),
        DiscordStatus::NotRunning => "Discord: not running".to_string(),
        DiscordStatus::Off => "Discord: off".to_string(),
    }
}

/// Pretty game name for the activity state, e.g. `valorant-win64-shipping`
/// -> `VALORANT`, `cs2` -> `CS2`, `minecraft` -> `Minecraft`.
pub fn pretty_game_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "valorant" | "valorant-win64-shipping" => return "VALORANT".to_string(),
        "cs2" | "csgo" => return "CS2".to_string(),
        "league of legends" | "leagueclientux" => return "League of Legends".to_string(),
        "gta5" | "gtav" => return "GTA V".to_string(),
        "wow" | "worldofwarcraft" => return "World of Warcraft".to_string(),
        _ => {}
    }
    let base = trimmed
        .strip_suffix(".exe")
        .or_else(|| trimmed.strip_suffix(".EXE"))
        .unwrap_or(trimmed);
    // Split separators into words and capitalize each word.
    let mut out = String::with_capacity(base.len());
    let mut start_word = true;
    for ch in base.chars() {
        if ch == '-' || ch == '_' || ch == ' ' {
            out.push(' ');
            start_word = true;
        } else if start_word {
            out.extend(ch.to_uppercase());
            start_word = false;
        } else {
            out.extend(ch.to_lowercase());
        }
    }
    out.trim().to_string()
}

/// State line of the activity: game first, then recording, else Idle.
pub fn activity_state(game: Option<&str>, recording: bool) -> String {
    if let Some(g) = game.map(str::trim).filter(|g| !g.is_empty()) {
        return format!("In {}", pretty_game_name(g));
    }
    if recording {
        "Recording".to_string()
    } else {
        "Idle".to_string()
    }
}

// ----------------------------------------------------------------------
// Discord IPC payloads (pure, tested)
// ----------------------------------------------------------------------

/// op 0 handshake: `{"op":0,"d":{"v":1,"client_id":"..."}}`.
pub fn handshake_payload(app_id: &str) -> Value {
    json!({ "op": 0, "d": { "v": 1, "client_id": app_id } })
}

/// op 1 SET_ACTIVITY with an activity object.
pub fn activity_payload(
    pid: u32,
    game: Option<&str>,
    recording: bool,
    started_unix: Option<u64>,
    nonce: &str,
) -> Value {
    let mut activity = json!({
        "details": DETAILS,
        "state": activity_state(game, recording),
    });
    if let Some(start) = started_unix {
        activity["timestamps"] = json!({ "start": start });
    }
    json!({
        "op": 1,
        "d": {
            "cmd": "SET_ACTIVITY",
            "args": { "pid": pid, "activity": activity },
            "nonce": nonce,
        }
    })
}

/// op 1 SET_ACTIVITY with `activity: null` (clears the presence).
pub fn clear_activity_payload(pid: u32, nonce: &str) -> Value {
    json!({
        "op": 1,
        "d": {
            "cmd": "SET_ACTIVITY",
            "args": { "pid": pid, "activity": Value::Null },
            "nonce": nonce,
        }
    })
}

/// Discord IPC frame: u32 little-endian length + JSON UTF-8 bytes.
pub fn frame_bytes(payload: &Value) -> Vec<u8> {
    let text = payload.to_string();
    let mut out = Vec::with_capacity(4 + text.len());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    out
}

pub fn pipe_names() -> Vec<String> {
    (0..10)
        .map(|i| format!(r"\\.\pipe\discord-ipc-{i}"))
        .collect()
}

// ----------------------------------------------------------------------
// Worker thread
// ----------------------------------------------------------------------

enum WorkerMsg {
    Update {
        enabled: bool,
        game: Option<String>,
        recording: bool,
    },
    Shutdown,
}

pub struct DiscordPresence {
    tx: Sender<WorkerMsg>,
    status: Arc<Mutex<DiscordStatus>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl DiscordPresence {
    pub fn start() -> Self {
        let (tx, rx) = channel::<WorkerMsg>();
        let status = Arc::new(Mutex::new(DiscordStatus::Off));
        let status_thread = status.clone();
        let join = std::thread::Builder::new()
            .name("saintclip-discord".into())
            .spawn(move || worker(rx, status_thread))
            .ok();
        Self { tx, status, join }
    }

    pub fn update(&self, enabled: bool, game: Option<String>, recording: bool) {
        let _ = self.tx.send(WorkerMsg::Update {
            enabled,
            game,
            recording,
        });
    }

    pub fn status(&self) -> DiscordStatus {
        self.status
            .lock()
            .map(|s| *s)
            .unwrap_or(DiscordStatus::Off)
    }

    /// Clears the activity, closes the pipe and stops the worker.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct WorkerState {
    enabled: bool,
    game: Option<String>,
    recording: bool,
    started_unix: Option<u64>,
    nonce: u64,
    dirty: bool,
    pipe: Option<std::fs::File>,
}

impl WorkerState {
    fn set_status(status: &Arc<Mutex<DiscordStatus>>, value: DiscordStatus) {
        if let Ok(mut s) = status.lock() {
            *s = value;
        }
    }

    fn next_nonce(&mut self) -> String {
        self.nonce = self.nonce.wrapping_add(1);
        format!("saintclip-{}", self.nonce)
    }

    fn close_pipe(&mut self, status: &Arc<Mutex<DiscordStatus>>, clear: bool) {
        if let Some(mut f) = self.pipe.take() {
            if clear {
                let nonce = self.next_nonce();
                let payload = clear_activity_payload(std::process::id(), &nonce);
                let _ = write_frame(&mut f, &payload);
            }
        }
        Self::set_status(status, DiscordStatus::Off);
    }

    /// One sync step: connect if needed, check the pipe, send activity when
    /// dirty (or as a 30 s refresh that also detects a restarted Discord).
    fn sync(&mut self, status: &Arc<Mutex<DiscordStatus>>) {
        if !app_id_configured() || !self.enabled {
            if self.pipe.is_some() {
                self.close_pipe(status, true);
            }
            Self::set_status(status, DiscordStatus::Off);
            return;
        }
        // Discord restarted or closed the pipe: drop it and reconnect at once.
        if let Some(f) = self.pipe.as_ref() {
            if !pipe_alive(f) {
                self.pipe = None;
                self.dirty = true;
            }
        }
        if self.pipe.is_none() {
            match connect_pipe() {
                Some(mut f) => {
                    let handshake = handshake_payload(DISCORD_APP_ID.trim());
                    if !write_frame(&mut f, &handshake) {
                        Self::set_status(status, DiscordStatus::NotRunning);
                        return;
                    }
                    self.pipe = Some(f);
                    if self.started_unix.is_none() {
                        self.started_unix = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()
                            .map(|d| d.as_secs());
                    }
                    self.dirty = true;
                }
                None => {
                    Self::set_status(status, DiscordStatus::NotRunning);
                    return;
                }
            }
        }
        if self.dirty {
            let nonce = self.next_nonce();
            let payload = activity_payload(
                std::process::id(),
                self.game.as_deref(),
                self.recording,
                self.started_unix,
                &nonce,
            );
            let ok = match self.pipe.as_mut() {
                Some(f) => write_frame(f, &payload),
                None => false,
            };
            if ok {
                self.dirty = false;
                Self::set_status(status, DiscordStatus::Connected);
            } else {
                // Broken pipe: close and try again right away.
                self.pipe = None;
                Self::set_status(status, DiscordStatus::NotRunning);
                if let Some(mut f) = connect_pipe() {
                    let handshake = handshake_payload(DISCORD_APP_ID.trim());
                    if write_frame(&mut f, &handshake) {
                        let ok2 = write_frame(&mut f, &payload);
                        if ok2 {
                            self.pipe = Some(f);
                            self.dirty = false;
                            Self::set_status(status, DiscordStatus::Connected);
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn worker(rx: std::sync::mpsc::Receiver<WorkerMsg>, status: Arc<Mutex<DiscordStatus>>) {
    let mut state = WorkerState {
        enabled: false,
        game: None,
        recording: false,
        started_unix: None,
        nonce: 0,
        dirty: false,
        pipe: None,
    };
    loop {
        // While off, block on the channel (no wakeups, no load). While on,
        // wake every 30 s to retry connecting or to refresh the presence.
        let msg = if state.enabled {
            match rx.recv_timeout(RETRY_INTERVAL) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    state.sync(&status);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => WorkerMsg::Shutdown,
            }
        } else {
            match rx.recv() {
                Ok(m) => m,
                Err(_) => break,
            }
        };
        match msg {
            WorkerMsg::Update {
                enabled,
                game,
                recording,
            } => {
                let state_changed = state.game != game || state.recording != recording;
                state.enabled = enabled;
                state.game = game;
                state.recording = recording;
                if state_changed {
                    state.dirty = true;
                }
                if !enabled {
                    state.close_pipe(&status, true);
                    WorkerState::set_status(&status, DiscordStatus::Off);
                } else {
                    state.sync(&status);
                }
            }
            WorkerMsg::Shutdown => {
                state.close_pipe(&status, true);
                WorkerState::set_status(&status, DiscordStatus::Off);
                break;
            }
        }
    }
}

// ----------------------------------------------------------------------
// Windows pipe transport (std file handles + PeekNamedPipe)
// ----------------------------------------------------------------------

#[cfg(windows)]
fn connect_pipe() -> Option<std::fs::File> {
    for name in pipe_names() {
        if let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
        {
            return Some(f);
        }
    }
    None
}

#[cfg(not(windows))]
fn connect_pipe() -> Option<std::fs::File> {
    None
}

fn write_frame(f: &mut std::fs::File, payload: &Value) -> bool {
    use std::io::Write;
    let bytes = frame_bytes(payload);
    f.write_all(&bytes).and_then(|_| f.flush()).is_ok()
}

#[cfg(windows)]
fn pipe_alive(f: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::PeekNamedPipe;
    let handle = HANDLE(f.as_raw_handle() as *mut std::ffi::c_void);
    let mut avail: u32 = 0;
    unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut avail), None) }.is_ok()
}

#[cfg(not(windows))]
fn pipe_alive(_f: &std::fs::File) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_payload_has_details_state_and_no_extras() {
        let p = activity_payload(42, Some("valorant-win64-shipping"), true, Some(1000), "n1");
        assert_eq!(p["op"], 1);
        assert_eq!(p["d"]["cmd"], "SET_ACTIVITY");
        assert_eq!(p["d"]["args"]["pid"], 42);
        assert_eq!(p["d"]["nonce"], "n1");
        let act = &p["d"]["args"]["activity"];
        assert_eq!(act["details"], "Clipping with saintclip");
        assert_eq!(act["state"], "In VALORANT");
        assert_eq!(act["timestamps"]["start"], 1000);
        assert!(act.get("party").is_none());
        assert!(act.get("buttons").is_none());
        assert!(act.get("assets").is_none());
    }

    #[test]
    fn activity_state_choices() {
        assert_eq!(activity_state(Some("cs2"), false), "In CS2");
        assert_eq!(activity_state(Some("minecraft"), true), "In Minecraft");
        assert_eq!(activity_state(None, true), "Recording");
        assert_eq!(activity_state(None, false), "Idle");
        assert_eq!(activity_state(Some("  "), false), "Idle");
        let p = activity_payload(7, None, true, None, "n2");
        assert_eq!(p["d"]["args"]["activity"]["state"], "Recording");
        assert!(p["d"]["args"]["activity"].get("timestamps").is_none());
        let c = clear_activity_payload(7, "n3");
        assert!(c["d"]["args"]["activity"].is_null());
        assert_eq!(c["d"]["cmd"], "SET_ACTIVITY");
    }

    #[test]
    fn handshake_and_frame_layout() {
        let h = handshake_payload("123456");
        assert_eq!(h["op"], 0);
        assert_eq!(h["d"]["v"], 1);
        assert_eq!(h["d"]["client_id"], "123456");
        let frame = frame_bytes(&h);
        let len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(len, frame.len() - 4);
        let text = std::str::from_utf8(&frame[4..]).unwrap();
        assert!(text.contains("\"op\":0"));
        assert_eq!(pipe_names().len(), 10);
        assert!(pipe_names()[0].ends_with(r"discord-ipc-0"));
        assert!(pipe_names()[9].ends_with(r"discord-ipc-9"));
    }

    #[test]
    fn status_texts() {
        assert_eq!(
            status_text(true, true, DiscordStatus::Connected),
            "Discord: connected"
        );
        assert_eq!(
            status_text(true, true, DiscordStatus::NotRunning),
            "Discord: not running"
        );
        assert_eq!(status_text(true, false, DiscordStatus::Connected), "Discord: off");
        assert_eq!(status_text(false, true, DiscordStatus::Connected), "Discord: off");
    }

    #[test]
    fn pretty_names_and_configured_flag() {
        assert_eq!(pretty_game_name("VALORANT-Win64-Shipping"), "VALORANT");
        assert_eq!(pretty_game_name("cs2"), "CS2");
        assert_eq!(pretty_game_name("minecraft"), "Minecraft");
        assert_eq!(pretty_game_name("rocketleague"), "Rocketleague");
        assert_eq!(app_id_configured(), !DISCORD_APP_ID.trim().is_empty());
        assert!(app_id_configured());
        assert_eq!(DISCORD_APP_ID, "1584931043352256564");
    }
}
