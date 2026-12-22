//! Automatic tag rules for saved clips, screenshots and long recordings.
//!
//! A detected game always wins. Only when no game is detected and the
//! foreground window is a browser whose title contains "chess.com", the file
//! gets the tag `chess.com`.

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

pub fn is_browser_exe(exe: &str) -> bool {
    let lower = exe.trim().to_ascii_lowercase();
    BROWSERS.iter().any(|b| *b == lower)
}

pub fn title_has_chess_com(title: &str) -> bool {
    title.to_lowercase().contains("chess.com")
}

/// Chooses the automatic tag: detected game first, otherwise `chess.com` when
/// the foreground window is a browser with chess.com in its title.
pub fn choose_tag(
    game: Option<&str>,
    foreground_exe: Option<&str>,
    window_title: Option<&str>,
) -> Option<String> {
    if let Some(g) = game.map(str::trim).filter(|g| !g.is_empty()) {
        return Some(g.to_string());
    }
    if let (Some(exe), Some(title)) = (foreground_exe, window_title) {
        if is_browser_exe(exe) && title_has_chess_com(title) {
            return Some(CHESS_TAG.to_string());
        }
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
        assert_eq!(choose_tag(None, Some("firefox.exe"), Some("YouTube")), None);
        assert_eq!(
            choose_tag(None, Some("notepad.exe"), Some("chess.com notes")),
            None
        );
        assert_eq!(choose_tag(None, Some("chrome.exe"), None), None);
        assert_eq!(choose_tag(None, Some("chrome.exe"), Some("")), None);
        assert_eq!(choose_tag(None, None, Some("chess.com")), None);
    }

    #[test]
    fn game_wins_over_chess_com() {
        assert_eq!(
            choose_tag(
                Some("VALORANT"),
                Some("chrome.exe"),
                Some("Chess.com - Play")
            ),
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
    }
}
