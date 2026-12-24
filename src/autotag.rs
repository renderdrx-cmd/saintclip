//! Automatic tag rules for saved clips, screenshots and long recordings.
//!
//! A detected game always wins. Only when no game is detected and the
//! foreground window is a browser that shows chess.com, the file gets the tag
//! `chess.com`.
//!
//! Chess.com is recognized in two ways:
//! 1. Normal browser tab: the window title contains "chess.com".
//! 2. Installed browser web app (PWA): the title has no "chess.com" (for
//!    example "Chess - Play & Learn" in Brave), so the window title must match
//!    one of the known whole-title patterns below.
//!
//! The browser process command line is not used. It belongs to the whole
//! process, not to one window: after a PWA was started, every later normal
//! window of the same browser process would carry the web app flag and get a
//! false tag. The window title is the only per-window signal we can trust.
//!
//! Add new patterns to the tables below; keep them narrow so other pages never
//! get the tag.

pub const CHESS_TAG: &str = "chess.com";

/// Browser processes that may show chess.com (lower case, with ".exe").
const BROWSERS: &[&str] = &[
    "brave.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "vivaldi.exe",
    "arc.exe",
    "zen.exe",
];

/// Exact window titles of installed chess.com web apps (PWA), lower case and
/// trimmed. A whole-title match is required so other pages never match.
const CHESS_PWA_TITLES: &[&str] = &[
    // chess.com web app (Brave, Chrome, Edge): "Chess - Play & Learn".
    "chess - play & learn",
];

pub fn is_browser_exe(exe: &str) -> bool {
    let lower = exe.trim().to_ascii_lowercase();
    BROWSERS.iter().any(|b| *b == lower)
}

pub fn title_has_chess_com(title: &str) -> bool {
    title.to_lowercase().contains("chess.com")
}

/// True when the whole window title matches a known chess.com web app title.
pub fn title_is_chess_pwa(title: &str) -> bool {
    let lower = title.trim().to_lowercase();
    CHESS_PWA_TITLES.iter().any(|p| *p == lower)
}

/// True when a browser window title belongs to chess.com: a normal tab with
/// "chess.com" in the title or an installed web app title.
pub fn title_matches_chess(title: &str) -> bool {
    title_has_chess_com(title) || title_is_chess_pwa(title)
}

/// Chooses the automatic tag: detected game first, otherwise `chess.com` when
/// the foreground window is a browser with a chess.com title or a known
/// chess.com web app title.
pub fn choose_tag(
    game: Option<&str>,
    foreground_exe: Option<&str>,
    window_title: Option<&str>,
) -> Option<String> {
    if let Some(g) = game.map(str::trim).filter(|g| !g.is_empty()) {
        return Some(g.to_string());
    }
    let Some(exe) = foreground_exe else {
        return None;
    };
    if !is_browser_exe(exe) {
        return None;
    }
    if window_title.is_some_and(title_matches_chess) {
        return Some(CHESS_TAG.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chess_tag_for_browser_title_only() {
        assert_eq!(
            choose_tag(
                None,
                Some("chrome.exe"),
                Some("Chess.com - Play Chess Online - Free Games")
            ),
            Some("chess.com".to_string())
        );
        assert_eq!(
            choose_tag(None, Some("BRAVE.EXE"), Some("CHEss.CoM puzzle")),
            Some("chess.com".to_string())
        );
        assert_eq!(
            choose_tag(None, Some("firefox.exe"), Some("YouTube")),
            None
        );
        assert_eq!(
            choose_tag(None, Some("notepad.exe"), Some("chess.com notes")),
            None
        );
        assert_eq!(choose_tag(None, Some("chrome.exe"), None), None);
        assert_eq!(choose_tag(None, Some("chrome.exe"), Some("")), None);
        assert_eq!(choose_tag(None, None, Some("chess.com")), None);
    }

    #[test]
    fn chess_tag_for_brave_pwa_title() {
        // Installed Brave web app: no "chess.com" in the window title.
        assert_eq!(
            choose_tag(None, Some("brave.exe"), Some("Chess - Play & Learn")),
            Some("chess.com".to_string())
        );
        // Case and spaces around the title do not matter.
        assert_eq!(
            choose_tag(None, Some("chrome.exe"), Some("  chess - PLAY & learn ")),
            Some("chess.com".to_string())
        );
        // The same title from a non-browser process is no tag.
        assert_eq!(
            choose_tag(None, Some("notepad.exe"), Some("Chess - Play & Learn")),
            None
        );
        // A PWA title of another app or a page with a similar title is no tag.
        assert_eq!(
            choose_tag(None, Some("brave.exe"), Some("Chess - Play & Learn - News")),
            None
        );
        assert_eq!(
            choose_tag(None, Some("brave.exe"), Some("Chess - Learn")),
            None
        );
    }

    #[test]
    fn chess_pwa_and_normal_brave_windows_are_separated() {
        // Case 1: the real PWA window (title of the installed web app) is
        // tagged, also in the same Brave process that shows other windows.
        assert_eq!(
            choose_tag(None, Some("brave.exe"), Some("Chess - Play & Learn")),
            Some("chess.com".to_string())
        );
        // Case 2: a normal tab with chess.com in the title is tagged.
        assert_eq!(
            choose_tag(
                None,
                Some("brave.exe"),
                Some("Chess.com - Play Chess Online - Brave")
            ),
            Some("chess.com".to_string())
        );
        // Case 3: another Brave window of the same process never gets the tag.
        // It was started after the PWA, but the process flag is not a window
        // signal, so the title alone decides.
        assert_eq!(
            choose_tag(None, Some("brave.exe"), Some("Example Domain - Brave")),
            None
        );
        assert_eq!(choose_tag(None, Some("brave.exe"), Some("Chess - Brave")), None);
        assert_eq!(choose_tag(None, Some("brave.exe"), Some("New Tab")), None);
    }

    #[test]
    fn game_wins_over_chess_com() {
        assert_eq!(
            choose_tag(Some("VALORANT"), Some("chrome.exe"), Some("Chess.com - Play")),
            Some("VALORANT".to_string())
        );
        // Empty game name counts as no game.
        assert_eq!(
            choose_tag(Some("  "), Some("msedge.exe"), Some("chess.com")),
            Some("chess.com".to_string())
        );
    }

    #[test]
    fn all_known_browsers_are_recognized() {
        for b in [
            "brave.exe",
            "chrome.exe",
            "msedge.exe",
            "firefox.exe",
            "opera.exe",
            "vivaldi.exe",
            "arc.exe",
            "zen.exe",
        ] {
            assert!(is_browser_exe(b), "{b} should be a browser");
        }
        assert!(!is_browser_exe("explorer.exe"));
        assert!(title_has_chess_com("Chess.com Daily Puzzle"));
        assert!(title_is_chess_pwa("Chess - Play & Learn"));
        assert!(title_matches_chess("Chess - Play & Learn"));
    }
}
