//! Offline voice clipping with Windows speech recognition (WinRT).
//!
//! Uses `Windows.Media.SpeechRecognition.SpeechRecognizer` with a list
//! constraint (fixed phrases, no free dictation). No network, no cloud, no
//! extra libraries. The recognizer only runs while the setting is on and the
//! app is not in the player/editor or a long recording. When the setting is
//! off no worker thread exists at all.

use anyhow::Result;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub const TEXT_OFF: &str = "Voice clipping: off";
pub const TEXT_LISTENING: &str = "Voice clipping: listening";
pub const TEXT_PAUSED: &str = "Voice clipping: paused";
pub const TEXT_STARTING: &str = "Voice clipping: starting…";
pub const TEXT_MIC_BUSY: &str = "Voice clipping: microphone in use";
pub const TEXT_NO_LANGUAGE: &str =
    "Speech language not installed (Windows Settings → Language → Speech)";

const PHRASES_EN: &[&str] = &["clip that", "clip this", "save clip", "clip it"];
const PHRASES_DE: &[&str] = &["clip das", "clip speichern"];

/// Phrases for the recognizer language. English is always included; German
/// recognizers also get the German command variants.
pub fn phrases_for_language(lang_tag: &str) -> Vec<&'static str> {
    let mut out = PHRASES_EN.to_vec();
    if lang_tag.trim().to_ascii_lowercase().starts_with("de") {
        out.extend_from_slice(PHRASES_DE);
    }
    out
}

/// Normalizes recognized text: lowercase, punctuation to spaces, single
/// spaces, trimmed. " Clip That! " -> "clip that".
pub fn normalize_phrase(text: &str) -> String {
    let mut out = String::new();
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lo in ch.to_lowercase() {
                out.push(lo);
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// True when the recognized text matches one of the command phrases for the
/// recognizer language (after normalization).
pub fn is_voice_command(text: &str, lang_tag: &str) -> bool {
    let norm = normalize_phrase(text);
    if norm.is_empty() {
        return false;
    }
    phrases_for_language(lang_tag)
        .iter()
        .any(|p| normalize_phrase(p) == norm)
}

/// Picks the recognizer language: English first, then German, else none.
pub fn pick_language(tags: &[String]) -> Option<String> {
    let clean: Vec<&str> = tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    let find_exact = |want: &str| -> Option<String> {
        clean
            .iter()
            .find(|t| t.eq_ignore_ascii_case(want))
            .map(|t| t.to_string())
    };
    let find_prefix = |want: &str| -> Option<String> {
        let want_dash = format!("{want}-");
        clean
            .iter()
            .find(|t| {
                let lo = t.to_ascii_lowercase();
                lo == *want || lo.starts_with(&want_dash)
            })
            .map(|t| t.to_string())
    };
    if let Some(t) = find_exact("en-US") {
        return Some(t);
    }
    if let Some(t) = find_prefix("en") {
        return Some(t);
    }
    if let Some(t) = find_exact("de-DE") {
        return Some(t);
    }
    find_prefix("de")
}

/// Short phrase list for the settings hint.
pub fn phrases_hint(lang_tag: &str) -> String {
    phrases_for_language(lang_tag)
        .iter()
        .map(|p| format!("\"{p}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceStatus {
    Off,
    Starting,
    Paused,
    Listening,
    MicrophoneBusy,
    Error(String),
}

/// Status line in Settings -> Recording.
pub fn status_text(available: bool, enabled: bool, status: &VoiceStatus) -> String {
    if !available {
        return TEXT_NO_LANGUAGE.to_string();
    }
    if !enabled {
        return TEXT_OFF.to_string();
    }
    match status {
        VoiceStatus::Off => TEXT_OFF.to_string(),
        VoiceStatus::Starting => TEXT_STARTING.to_string(),
        VoiceStatus::Paused => TEXT_PAUSED.to_string(),
        VoiceStatus::Listening => TEXT_LISTENING.to_string(),
        VoiceStatus::MicrophoneBusy => TEXT_MIC_BUSY.to_string(),
        VoiceStatus::Error(msg) => format!("Voice clipping: {msg}"),
    }
}

/// Detects the installed speech language on a short-lived worker thread.
/// Returns the language tag (English preferred, then German) or `None` when
/// no usable speech language is installed.
pub fn detect_language() -> Option<String> {
    #[cfg(windows)]
    {
        std::thread::spawn(|| win::detect_language())
            .join()
            .ok()
            .flatten()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

enum VoiceCmd {
    SetActive(bool),
    /// Session ended on its own (true = microphone unavailable).
    SessionEnded(bool),
    Shutdown,
}

/// Owns the recognizer worker (only while the setting is on).
pub struct VoiceClipping {
    tx: Sender<VoiceCmd>,
    triggers: Receiver<()>,
    status: Arc<Mutex<VoiceStatus>>,
    join: Option<JoinHandle<()>>,
}

impl VoiceClipping {
    pub fn start(lang: String) -> Result<Self> {
        let (tx, rx) = channel::<VoiceCmd>();
        let tx_worker = tx.clone();
        let (trig_tx, trig_rx) = channel::<()>();
        let status = Arc::new(Mutex::new(VoiceStatus::Starting));
        #[cfg(windows)]
        let join = {
            let status_thread = status.clone();
            let status_worker = status.clone();
            std::thread::Builder::new()
                .name("saintclip-voice".into())
                .spawn(move || {
                    crate::log::guard_worker(
                        "saintclip-voice",
                        |msg| {
                            crate::log::warn(&format!("Voice clipping worker stopped after a panic: {msg}"));
                            set_status(&status_thread, VoiceStatus::Error("worker stopped".into()));
                        },
                        || win::worker_loop(rx, trig_tx, tx_worker, status_worker, lang),
                    );
                })?
        };
        #[cfg(not(windows))]
        let join = {
            let _ = (rx, trig_tx, lang);
            return Err(anyhow::anyhow!("voice clipping is available on Windows only"));
        };
        Ok(Self {
            tx,
            triggers: trig_rx,
            status,
            join: Some(join),
        })
    }

    /// Pauses (start/stop the continuous session) or resumes recognition.
    pub fn set_active(&self, active: bool) {
        let _ = self.tx.send(VoiceCmd::SetActive(active));
    }

    pub fn status(&self) -> VoiceStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(VoiceStatus::Off)
    }

    /// True when at least one voice command was recognized since the last poll.
    pub fn poll_trigger(&self) -> bool {
        let mut got = false;
        while self.triggers.try_recv().is_ok() {
            got = true;
        }
        got
    }

    /// Stops the session and joins the worker. Blocks the channel when idle.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(VoiceCmd::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn set_status(shared: &Arc<Mutex<VoiceStatus>>, value: VoiceStatus) {
    if let Ok(mut s) = shared.lock() {
        *s = value;
    }
}

fn set_status_if_changed(shared: &Arc<Mutex<VoiceStatus>>, value: VoiceStatus) -> bool {
    if let Ok(mut s) = shared.lock() {
        if *s == value {
            return false;
        }
        *s = value;
        return true;
    }
    false
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::time::Duration;
    use windows::core::HSTRING;
    use windows::Foundation::Collections::IIterable;
    use windows::Foundation::TypedEventHandler;
    use windows::Globalization::Language;
    use windows::Media::SpeechRecognition::{
        SpeechContinuousRecognitionResultGeneratedEventArgs, SpeechContinuousRecognitionSession,
        SpeechRecognitionConfidence, SpeechRecognitionListConstraint,
        SpeechRecognitionResultStatus, SpeechRecognizer,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    fn build_recognizer(lang_tag: &str) -> Result<SpeechRecognizer> {
        let language = Language::CreateLanguage(&HSTRING::from(lang_tag))?;
        let recognizer = SpeechRecognizer::Create(&language)?;
        let phrases: Vec<HSTRING> = phrases_for_language(lang_tag)
            .iter()
            .map(|p| HSTRING::from(*p))
            .collect();
        let iterable: IIterable<HSTRING> = phrases.try_into()?;
        let constraint = SpeechRecognitionListConstraint::Create(&iterable)?;
        let constraints = recognizer.Constraints()?;
        constraints.Clear()?;
        constraints.Append(&constraint)?;
        let compiled = recognizer.CompileConstraintsAsync()?.get()?;
        if compiled.Status()? != SpeechRecognitionResultStatus::Success {
            anyhow::bail!("speech grammar could not be compiled");
        }
        Ok(recognizer)
    }

    pub(super) fn detect_language() -> Option<String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let result = (|| -> Option<String> {
                let mut tags: Vec<String> = Vec::new();
                if let Ok(list) = SpeechRecognizer::SupportedTopicLanguages() {
                    for l in list {
                        if let Ok(t) = l.LanguageTag() {
                            tags.push(t.to_string_lossy().to_string());
                        }
                    }
                }
                if let Ok(sys) = SpeechRecognizer::SystemSpeechLanguage() {
                    if let Ok(t) = sys.LanguageTag() {
                        let s = t.to_string_lossy().to_string();
                        if !tags.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                            tags.push(s);
                        }
                    }
                }
                let tag = pick_language(&tags)?;
                // Only report a language when the grammar really compiles
                // (the speech pack for this language is installed).
                if build_recognizer(&tag).is_ok() {
                    Some(tag)
                } else {
                    None
                }
            })();
            CoUninitialize();
            result
        }
    }

    pub(super) fn worker_loop(
        rx: Receiver<VoiceCmd>,
        triggers: Sender<()>,
        cmd_tx: Sender<VoiceCmd>,
        status: Arc<Mutex<VoiceStatus>>,
        lang: String,
    ) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let run = |rx: Receiver<VoiceCmd>, triggers: Sender<()>, status: Arc<Mutex<VoiceStatus>>| {
            let recognizer = match build_recognizer(&lang) {
                Ok(r) => r,
                Err(e) => {
                    crate::log::warn(&format!(
                        "Voice clipping: speech recognizer could not be created: {e:#}"
                    ));
                    set_status(&status, VoiceStatus::Error("not available".into()));
                    return;
                }
            };
            let session = match recognizer.ContinuousRecognitionSession() {
                Ok(s) => s,
                Err(e) => {
                    crate::log::warn(&format!(
                        "Voice clipping: continuous recognition is not available: {e:#}"
                    ));
                    set_status(&status, VoiceStatus::Error("not available".into()));
                    return;
                }
            };
            let trig = triggers.clone();
            let status_cb = status.clone();
            let lang_cb = lang.clone();
            let cmd_cb = cmd_tx.clone();
            let handler = TypedEventHandler::<
                SpeechContinuousRecognitionSession,
                SpeechContinuousRecognitionResultGeneratedEventArgs,
            >::new(move |_sender, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let Ok(result) = args.Result() else {
                    return Ok(());
                };
                let rstatus = result
                    .Status()
                    .unwrap_or(SpeechRecognitionResultStatus::Unknown);
                if rstatus == SpeechRecognitionResultStatus::MicrophoneUnavailable {
                    if set_status_if_changed(&status_cb, VoiceStatus::MicrophoneBusy) {
                        crate::log::warn(
                            "Voice clipping: microphone is not available (in use or blocked).",
                        );
                    }
                    let _ = cmd_cb.send(VoiceCmd::SessionEnded(true));
                    return Ok(());
                }
                if rstatus != SpeechRecognitionResultStatus::Success {
                    crate::log::info(&format!(
                        "Voice clipping: recognition result without success status ({rstatus:?})."
                    ));
                    return Ok(());
                }
                let conf = result
                    .Confidence()
                    .unwrap_or(SpeechRecognitionConfidence::Medium);
                let conf_name = match conf {
                    SpeechRecognitionConfidence::High => "High",
                    SpeechRecognitionConfidence::Medium => "Medium",
                    SpeechRecognitionConfidence::Low => "Low",
                    SpeechRecognitionConfidence::Rejected => "Rejected",
                    _ => "Unknown",
                };
                if let Ok(text) = result.Text() {
                    let text = text.to_string_lossy();
                    let matched = is_voice_command(&text, &lang_cb);
                    // Every recognized phrase is logged with its confidence,
                    // so a missed trigger can be told apart (level vs.
                    // confidence vs. phrase).
                    crate::log::info(&format!(
                        "Voice clipping: heard '{text}' (confidence {conf_name}, command match {matched})."
                    ));
                    let usable = !matches!(
                        conf,
                        SpeechRecognitionConfidence::Low | SpeechRecognitionConfidence::Rejected
                    );
                    if matched && usable {
                        let _ = trig.send(());
                    } else if matched {
                        crate::log::info(
                            "Voice clipping: command text matched but confidence was too low; no clip saved.",
                        );
                    }
                }
                Ok(())
            });
            let token = match session.ResultGenerated(&handler) {
                Ok(t) => t,
                Err(e) => {
                    crate::log::warn(&format!(
                        "Voice clipping: result handler could not be registered: {e:#}"
                    ));
                    set_status(&status, VoiceStatus::Error("not available".into()));
                    return;
                }
            };
            let cmd_done = cmd_tx.clone();
            let status_done = status.clone();
            let done_handler = TypedEventHandler::<
                SpeechContinuousRecognitionSession,
                windows::Media::SpeechRecognition::SpeechContinuousRecognitionCompletedEventArgs,
            >::new(move |_sender, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let st = args
                    .Status()
                    .unwrap_or(SpeechRecognitionResultStatus::Unknown);
                // A normal Stop (pause/shutdown) completes with Success or
                // UserCanceled; only unexpected ends inform the worker.
                if st == SpeechRecognitionResultStatus::Success
                    || st == SpeechRecognitionResultStatus::UserCanceled
                {
                    return Ok(());
                }
                let mic = st == SpeechRecognitionResultStatus::MicrophoneUnavailable;
                if mic && set_status_if_changed(&status_done, VoiceStatus::MicrophoneBusy) {
                    crate::log::warn(
                        "Voice clipping: microphone is not available (in use or blocked).",
                    );
                }
                let _ = cmd_done.send(VoiceCmd::SessionEnded(mic));
                Ok(())
            });
            let done_token = match session.Completed(&done_handler) {
                Ok(t) => Some(t),
                Err(e) => {
                    crate::log::warn(&format!(
                        "Voice clipping: completion handler could not be registered: {e:#}"
                    ));
                    None
                }
            };

            let mut active = false;
            let mut running = false;
            loop {
                let msg = if active && !running {
                    match rx.recv_timeout(Duration::from_secs(5)) {
                        Ok(m) => Some(m),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            Some(VoiceCmd::Shutdown)
                        }
                    }
                } else {
                    Some(rx.recv().unwrap_or(VoiceCmd::Shutdown))
                };
                if let Some(cmd) = msg {
                    match cmd {
                        VoiceCmd::SetActive(a) => {
                            active = a;
                            if !active && running {
                                let _ = session.StopAsync().and_then(|op| op.get());
                                running = false;
                                set_status(&status, VoiceStatus::Paused);
                            }
                        }
                        VoiceCmd::SessionEnded(mic) => {
                            if active && running {
                                running = false;
                                if mic {
                                    if set_status_if_changed(&status, VoiceStatus::MicrophoneBusy) {
                                        crate::log::warn(
                                            "Voice clipping: microphone is not available (in use or blocked).",
                                        );
                                    }
                                } else {
                                    set_status(&status, VoiceStatus::Error("recognition stopped".into()));
                                }
                            } else if !active {
                                running = false;
                            }
                        }
                        VoiceCmd::Shutdown => {
                            if running {
                                let _ = session.StopAsync().and_then(|op| op.get());
                            }
                            break;
                        }
                    }
                }
                if active && !running {
                    match session.StartAsync().and_then(|op| op.get()) {
                        Ok(()) => {
                            running = true;
                            set_status(&status, VoiceStatus::Listening);
                            crate::log::info(&format!(
                                "Voice clipping: listening (language {}, phrases: {}).",
                                lang,
                                phrases_for_language(&lang).join(", ")
                            ));
                        }
                        Err(e) => {
                            let code = e.code().0 as u32;
                            let text = e.to_string().to_ascii_lowercase();
                            let mic_busy = code == 0x8004_5509
                                || code == 0x8004_5006
                                || text.contains("microphone")
                                || text.contains("device is busy")
                                || text.contains("device busy");
                            let new_status = if mic_busy {
                                VoiceStatus::MicrophoneBusy
                            } else {
                                VoiceStatus::Error("recognizer could not start".into())
                            };
                            if set_status_if_changed(&status, new_status) {
                                crate::log::warn(&format!(
                                    "Voice clipping: {} (0x{:08X}); retrying.",
                                    if mic_busy {
                                        "microphone is in use or blocked by an exclusive device"
                                    } else {
                                        "speech recognition could not start"
                                    },
                                    code
                                ));
                            }
                            let _ = session.StopAsync().and_then(|op| op.get());
                        }
                    }
                }
            }
            let _ = session.RemoveResultGenerated(token);
            if let Some(t) = done_token {
                let _ = session.RemoveCompleted(t);
            }
        };
        let run_rx = rx;
        let _ = run(run_rx, triggers, status.clone());
        set_status(&status, VoiceStatus::Off);
        unsafe {
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_phrases() {
        assert_eq!(normalize_phrase("  Clip That! "), "clip that");
        assert_eq!(normalize_phrase("CLIP   this, please"), "clip this please");
        assert_eq!(normalize_phrase("save-clip"), "save clip");
        assert_eq!(normalize_phrase("Clip das."), "clip das");
        assert_eq!(normalize_phrase("..."), "");
    }

    #[test]
    fn matches_only_command_phrases() {
        for (text, lang, want) in [
            ("Clip that.", "en-US", true),
            ("clip this", "en-US", true),
            ("Save clip!", "en-US", true),
            ("clip it", "en-US", true),
            ("clip das", "de-DE", true),
            ("Clip speichern!", "de-DE", true),
            ("clip das", "en-US", false),
            ("clip speichern", "en-US", false),
            ("not clip that", "en-US", false),
            ("clipping that", "en-US", false),
            ("clip", "en-US", false),
            ("", "en-US", false),
        ] {
            assert_eq!(is_voice_command(text, lang), want, "{text} / {lang}");
        }
    }

    #[test]
    fn phrases_depend_on_language() {
        let en = phrases_for_language("en-US");
        assert_eq!(en, vec!["clip that", "clip this", "save clip", "clip it"]);
        let de = phrases_for_language("de-DE");
        assert!(de.contains(&"clip das"));
        assert!(de.contains(&"clip speichern"));
        assert!(de.contains(&"clip that"));
    }

    #[test]
    fn language_prefers_english_then_german() {
        let tags = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            pick_language(&tags(&["de-DE", "en-GB", "en-US"])),
            Some("en-US".to_string())
        );
        assert_eq!(
            pick_language(&tags(&["de-DE", "en-GB"])),
            Some("en-GB".to_string())
        );
        assert_eq!(
            pick_language(&tags(&["fr-FR", "de-DE"])),
            Some("de-DE".to_string())
        );
        assert_eq!(pick_language(&tags(&["fr-FR", "es-ES"])), None);
        assert_eq!(pick_language(&[]), None);
    }

    #[test]
    fn status_lines() {
        assert_eq!(
            status_text(false, true, &VoiceStatus::Listening),
            "Speech language not installed (Windows Settings → Language → Speech)"
        );
        assert_eq!(
            status_text(true, false, &VoiceStatus::Listening),
            "Voice clipping: off"
        );
        assert_eq!(
            status_text(true, true, &VoiceStatus::Listening),
            "Voice clipping: listening"
        );
        assert_eq!(
            status_text(true, true, &VoiceStatus::Paused),
            "Voice clipping: paused"
        );
        assert_eq!(
            status_text(true, true, &VoiceStatus::MicrophoneBusy),
            "Voice clipping: microphone in use"
        );
    }
}
