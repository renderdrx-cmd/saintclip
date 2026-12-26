//! Discord Rich Presence over the local Discord IPC named pipe only.
//!
//! No network, no login, no other server. The application ID lives in
//! `DISCORD_APP_ID`; while it is empty the feature is off and the switch in
//! the settings is disabled. When it is set the switch is active (default on). Connecting and writing happen on one worker
//! thread that sleeps on a channel receive (no busy loop). When Discord is not
//! running it retries every 30 seconds.

use crate::log;
use serde_json::{json, Value};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// Discord IPC frame: u32 little-endian opcode + u32 little-endian length +
/// JSON UTF-8 bytes. The opcode comes from `payload["op"]` (default 1) and is
/// not repeated inside the JSON body. Without the opcode Discord closes the
/// pipe with `{"code":1003,"message":"protocol error"}`.
pub fn frame_bytes(payload: &Value) -> Vec<u8> {
    let op = payload.get("op").and_then(Value::as_u64).unwrap_or(1) as u32;
    // The payload builders nest the JSON body under "d". Discord IPC expects
    // the body fields at the top level, without "op" and without "d".
    let body = match payload.get("d") {
        Some(d) => d.clone(),
        None => {
            let mut b = payload.clone();
            if let Some(obj) = b.as_object_mut() {
                obj.remove("op");
            }
            b
        }
    };
    let text = body.to_string();
    let mut out = Vec::with_capacity(8 + text.len());
    out.extend_from_slice(&op.to_le_bytes());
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
    reader: IpcReader,
    last_error: Option<(String, Instant)>,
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

    /// Logs an IPC error. The same message is repeated at most every 30 s.
    fn warn_error(&mut self, msg: &str) {
        let due = match &self.last_error {
            Some((prev, at)) => prev != msg || at.elapsed() >= RETRY_INTERVAL,
            None => true,
        };
        if due {
            log::warn(&format!("Discord presence: {msg}"));
            self.last_error = Some((msg.to_string(), Instant::now()));
        }
    }

    /// Reads all pending frames. Answers PING (op 3) with PONG (op 4).
    /// Returns the first other frame as (opcode, json).
    fn read_frame(&mut self) -> Option<(u32, Value)> {
        let f = self.pipe.as_mut()?;
        let frames = self.reader.poll(f);
        for (op, v) in frames {
            if op == 3 {
                use std::io::Write;
                let pong = frame_bytes(&json!({ "op": 4 }));
                let _ = f.write_all(&pong).and_then(|_| f.flush());
                continue;
            }
            return Some((op, v));
        }
        None
    }

    /// Waits up to `timeout` for the next frame from Discord.
    fn wait_frame(&mut self, timeout: Duration) -> Option<(u32, Value)> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = self.read_frame() {
                return Some(frame);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn drop_pipe(&mut self) {
        self.pipe = None;
        self.reader = IpcReader::default();
    }

    fn close_pipe(&mut self, status: &Arc<Mutex<DiscordStatus>>, clear: bool) {
        if let Some(mut f) = self.pipe.take() {
            if clear {
                let nonce = self.next_nonce();
                let payload = clear_activity_payload(std::process::id(), &nonce);
                let _ = write_frame(&mut f, &payload);
            }
        }
        self.reader = IpcReader::default();
        Self::set_status(status, DiscordStatus::Off);
    }

    /// One sync step: connect if needed, check the pipe, send activity when
    /// dirty. Responses from Discord are read and errors are logged.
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
            if pipe_pending(f).is_none() {
                self.drop_pipe();
                self.dirty = true;
            } else {
                // Drain pending frames so the pipe stays empty.
                let _ = self.read_frame();
            }
        }
        if self.pipe.is_none() {
            match connect_pipe() {
                Some(mut f) => {
                    let handshake = handshake_payload(DISCORD_APP_ID.trim());
                    if !write_frame(&mut f, &handshake) {
                        self.warn_error("could not write the handshake to the Discord pipe");
                        Self::set_status(status, DiscordStatus::NotRunning);
                        return;
                    }
                    self.pipe = Some(f);
                    self.reader = IpcReader::default();
                    // Discord answers with READY, or closes the pipe (op 2)
                    // with an error such as "Invalid Client ID".
                    match self.wait_frame(Duration::from_secs(2)) {
                        Some((1, v)) if v.get("evt").and_then(Value::as_str) == Some("READY") => {
                            self.last_error = None;
                            log::info("Discord presence connected (IPC handshake accepted).");
                        }
                        Some((2, v)) => {
                            self.warn_error(&format!("Discord closed the connection: {v}"));
                            self.drop_pipe();
                            Self::set_status(status, DiscordStatus::NotRunning);
                            return;
                        }
                        Some((_, v)) => {
                            self.warn_error(&format!("unexpected handshake reply: {v}"));
                            self.drop_pipe();
                            Self::set_status(status, DiscordStatus::NotRunning);
                            return;
                        }
                        None => {
                            self.warn_error("Discord did not answer the handshake");
                            self.drop_pipe();
                            Self::set_status(status, DiscordStatus::NotRunning);
                            return;
                        }
                    }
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
            if !ok {
                // Broken pipe: drop it and retry at once once.
                self.drop_pipe();
                Self::set_status(status, DiscordStatus::NotRunning);
                if let Some(mut f) = connect_pipe() {
                    let handshake = handshake_payload(DISCORD_APP_ID.trim());
                    if write_frame(&mut f, &handshake) {
                        self.pipe = Some(f);
                        self.reader = IpcReader::default();
                        if matches!(self.wait_frame(Duration::from_secs(2)), Some((1, v)) if v.get("evt").and_then(Value::as_str) == Some("READY"))
                        {
                            let nonce = self.next_nonce();
                            let payload = activity_payload(
                                std::process::id(),
                                self.game.as_deref(),
                                self.recording,
                                self.started_unix,
                                &nonce,
                            );
                            let ok2 = match self.pipe.as_mut() {
                                Some(f) => write_frame(f, &payload),
                                None => false,
                            };
                            if ok2 {
                                self.check_activity_reply(status);
                                return;
                            }
                        }
                        self.drop_pipe();
                    }
                }
                return;
            }
            self.check_activity_reply(status);
        }
    }

    /// Waits for the SET_ACTIVITY reply, logs errors and sets the status.
    fn check_activity_reply(&mut self, status: &Arc<Mutex<DiscordStatus>>) {
        self.dirty = false;
        match self.wait_frame(Duration::from_secs(1)) {
            Some((2, v)) => {
                self.warn_error(&format!("Discord closed the connection: {v}"));
                self.drop_pipe();
                Self::set_status(status, DiscordStatus::NotRunning);
            }
            Some((_, v)) if v.get("evt").and_then(Value::as_str) == Some("ERROR") => {
                let msg = v
                    .get("data")
                    .and_then(|d| d.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                self.warn_error(&format!("Discord rejected the activity: {msg}"));
                Self::set_status(status, DiscordStatus::Connected);
            }
            Some((_, v)) if v.get("data").is_some_and(|d| !d.is_null()) => {
                // Discord echoes the accepted activity (name/details/state).
                // Log one line per sent activity so the log shows what the
                // client accepted even when the profile does not show it.
                if let Some(d) = v.get("data") {
                    log::info(&format!(
                        "Discord activity accepted: {} / {} / {}",
                        d.get("name").and_then(Value::as_str).unwrap_or("-"),
                        d.get("details").and_then(Value::as_str).unwrap_or("-"),
                        d.get("state").and_then(Value::as_str).unwrap_or("-")
                    ));
                }
                self.last_error = None;
                Self::set_status(status, DiscordStatus::Connected);
            }
            Some((_, v)) => {
                self.warn_error(&format!("Discord did not accept the activity: {v}"));
                Self::set_status(status, DiscordStatus::Connected);
            }
            None => {
                self.warn_error("Discord did not answer SET_ACTIVITY");
                Self::set_status(status, DiscordStatus::Connected);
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
        reader: IpcReader::default(),
        last_error: None,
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

/// Bytes waiting in the pipe. `None` = pipe closed or broken.
#[cfg(windows)]
fn pipe_pending(f: &std::fs::File) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::PeekNamedPipe;
    let handle = HANDLE(f.as_raw_handle() as *mut std::ffi::c_void);
    let mut avail: u32 = 0;
    unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut avail), None) }.ok()?;
    Some(avail)
}

#[cfg(not(windows))]
fn pipe_pending(_f: &std::fs::File) -> Option<u32> {
    None
}

/// Reads the bytes that are ready in the pipe without blocking.
#[cfg(windows)]
fn read_available(f: &mut std::fs::File) -> Option<Vec<u8>> {
    use std::io::Read;
    let avail = pipe_pending(f)?;
    if avail == 0 {
        return Some(Vec::new());
    }
    let mut buf = vec![0u8; avail as usize];
    let mut read = 0usize;
    while read < buf.len() {
        let n = f.read(&mut buf[read..]).ok()?;
        if n == 0 {
            break;
        }
        read += n;
    }
    buf.truncate(read);
    Some(buf)
}

#[cfg(not(windows))]
fn read_available(_f: &mut std::fs::File) -> Option<Vec<u8>> {
    None
}

/// Splits the incoming byte stream into IPC frames (opcode, length, JSON).
#[derive(Default)]
struct IpcReader {
    buf: Vec<u8>,
}

impl IpcReader {
    /// Adds bytes and returns all complete frames as (opcode, json).
    fn feed(&mut self, bytes: &[u8]) -> Vec<(u32, Value)> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if self.buf.len() < 8 {
                break;
            }
            let op = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]);
            let len = u32::from_le_bytes([self.buf[4], self.buf[5], self.buf[6], self.buf[7]]) as usize;
            if self.buf.len() < 8 + len {
                break;
            }
            let text = String::from_utf8_lossy(&self.buf[8..8 + len]).to_string();
            let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            out.push((op, value));
            self.buf.drain(..8 + len);
        }
        out
    }

    /// Reads all pending bytes from the pipe and returns complete frames.
    fn poll(&mut self, f: &mut std::fs::File) -> Vec<(u32, Value)> {
        match read_available(f) {
            Some(bytes) if !bytes.is_empty() => self.feed(&bytes),
            _ => Vec::new(),
        }
    }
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
        let op = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
        let len = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
        assert_eq!(op, 0);
        assert_eq!(len, frame.len() - 8);
        let text = std::str::from_utf8(&frame[8..]).unwrap();
        assert!(text.contains("\"client_id\":\"123456\""));
        assert!(!text.contains("\"op\""));
        assert!(!text.contains("\"d\""));
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["v"], 1);
        assert_eq!(parsed["client_id"], "123456");
        // A frame with op 1 (SET_ACTIVITY) uses opcode 1.
        let a = frame_bytes(&activity_payload(1, None, false, None, "n"));
        assert_eq!(u32::from_le_bytes([a[0], a[1], a[2], a[3]]), 1);
        assert_eq!(
            u32::from_le_bytes([a[4], a[5], a[6], a[7]]) as usize,
            a.len() - 8
        );
        // Reader: split frame in two parts, then a close frame (op 2).
        let mut r = IpcReader::default();
        assert!(r.feed(&frame[..5]).is_empty());
        let got = r.feed(&frame[5..]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, 0);
        assert_eq!(got[0].1["client_id"], "123456");
        let close = frame_bytes(&json!({ "op": 2, "code": 1003, "message": "protocol error" }));
        let got2 = r.feed(&close);
        assert_eq!(got2[0].0, 2);
        assert_eq!(got2[0].1["code"], 1003);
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
