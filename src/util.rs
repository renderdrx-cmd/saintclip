//! Kleine Hilfsfunktionen (Zeitstempel, Dateinamen).

use std::time::{SystemTime, UNIX_EPOCH};

/// Sekunden seit 1970-01-01 (UTC).
pub fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// Zerlegt Unix-Sekunden in (Jahr, Monat, Tag, Stunde, Minute, Sekunde) in UTC.
/// Algorithmus nach Howard Hinnant (civil_from_days).
pub fn utc_parts(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    let hour = (rem / 3600) as u32;
    let minute = ((rem % 3600) / 60) as u32;
    let second = (rem % 60) as u32;
    (year, m as u32, d as u32, hour, minute, second)
}

/// "2026-12-19 12:34:56" (UTC) fuer Logzeilen.
pub fn log_timestamp(t: SystemTime) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(unix_secs(t));
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}Z")
}

/// "20261219_123456" (UTC) fuer Dateinamen.
pub fn file_timestamp(t: SystemTime) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(unix_secs(t));
    format!("{y:04}{mo:02}{d:02}_{h:02}{mi:02}{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn known_dates() {
        let t = UNIX_EPOCH + Duration::from_secs(0);
        assert_eq!(utc_parts(unix_secs(t)), (1970, 1, 1, 0, 0, 0));
        let t = UNIX_EPOCH + Duration::from_secs(1_763_000_000);
        // 2025-11-13 02:13:20 UTC
        assert_eq!(utc_parts(unix_secs(t)), (2025, 11, 13, 2, 13, 20));
        let t = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(utc_parts(unix_secs(t)), (2000, 2, 29, 0, 0, 0));
    }

    #[test]
    fn formats() {
        let t = UNIX_EPOCH + Duration::from_secs(1_763_000_000);
        assert_eq!(log_timestamp(t), "2025-11-13 02:13:20Z");
        assert_eq!(file_timestamp(t), "20251113_021320");
    }
}
