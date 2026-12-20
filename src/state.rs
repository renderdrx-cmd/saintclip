//! Small ownership/state helpers that are plain Rust and unit-tested.
//!
//! Long recording state: the state is set before the capture and audio
//! pipelines start, so a Bookmark event that arrives right after the start
//! never sees an idle state while the recording is already starting.

/// State of a long recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LongState {
    /// No long recording.
    #[default]
    Idle,
    /// Long recording was requested; pipelines are starting.
    Starting,
    /// Pipelines are running and marks can be recorded.
    Active,
}

/// Pure state machine for the long recording and its Bookmark hotkey.
#[derive(Debug, Default)]
pub struct LongControl {
    state: LongState,
}

impl LongControl {
    #[allow(dead_code)]
    pub fn state(&self) -> LongState {
        self.state
    }

    /// Marks the long recording as starting. Returns false when a long
    /// recording is already starting or active.
    pub fn begin(&mut self) -> bool {
        if self.state != LongState::Idle {
            return false;
        }
        self.state = LongState::Starting;
        true
    }

    /// The pipelines are running.
    pub fn activate(&mut self) {
        if self.state == LongState::Starting {
            self.state = LongState::Active;
        }
    }

    /// The long recording failed, stopped or was saved.
    pub fn reset(&mut self) {
        self.state = LongState::Idle;
    }

    /// True while a long recording is starting or running. Bookmark is
    /// accepted in both states, so a fast F8 right after the start works.
    pub fn accepts_bookmark(&self) -> bool {
        self.state != LongState::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmark_is_rejected_only_when_no_long_recording_runs() {
        let c = LongControl::default();
        assert!(!c.accepts_bookmark());
        assert_eq!(c.state(), LongState::Idle);
    }

    #[test]
    fn state_is_set_before_the_first_bookmark_is_queried() {
        let mut c = LongControl::default();
        // Start request: state is set before any pipeline exists.
        assert!(c.begin());
        assert_eq!(c.state(), LongState::Starting);
        // A Bookmark arriving right now must not be rejected.
        assert!(c.accepts_bookmark());
        // Starting a second long recording is rejected while starting.
        assert!(!c.begin());
        // Pipelines are ready.
        c.activate();
        assert_eq!(c.state(), LongState::Active);
        assert!(c.accepts_bookmark());
        // Stop or failure resets the state.
        c.reset();
        assert_eq!(c.state(), LongState::Idle);
        assert!(!c.accepts_bookmark());
    }

    #[test]
    fn failed_start_can_be_retried() {
        let mut c = LongControl::default();
        assert!(c.begin());
        c.reset();
        assert!(c.begin());
        c.activate();
        c.reset();
        assert!(c.begin());
    }
}
