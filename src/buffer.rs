//! Ringpuffer fuer bereits kodierte Pakete (Video und Audio).
//!
//! Es wird nichts nachkodiert: der Encoder laeuft staendig und legt fertige
//! Frames/Pakete hier ab. Fuer einen Clip werden nur die passenden Pakete
//! herauskopiert und in eine MP4-Datei geschrieben.

use std::collections::VecDeque;

/// Ein kodiertes Paket mit Zeitstempel in 100-ns-Einheiten.
#[derive(Debug, Clone)]
pub struct EncodedSample {
    /// Praesentationszeit (100 ns, QPC-Zeitbasis).
    pub pts: i64,
    /// Dauer in 100 ns.
    pub duration: i64,
    /// Fertige Nutzdaten (Video: AVCC/Laengenpraefixe, Audio: roher AAC-Frame).
    pub data: Vec<u8>,
    /// Nur Video: ist dieser Frame ein Keyframe (IDR)?
    pub keyframe: bool,
}

/// Ergebnis der Clip-Auswahl aus dem Video-Ring.
#[derive(Debug, Clone)]
pub struct ClipRange {
    /// Index des ersten Samples im Ring.
    pub start_idx: usize,
    /// PTS des ersten Samples.
    pub start_pts: i64,
    /// Ende des Clips (PTS des letzten Frames + dessen Dauer).
    pub end_pts: i64,
    /// Gewuenschter Start (nur zur Information; der echte Start ist der Keyframe davor).
    #[allow(dead_code)]
    pub wanted_start_pts: i64,
}

pub struct SampleRing {
    samples: VecDeque<EncodedSample>,
    /// Maximale Aufbewahrungsdauer in 100 ns ab dem neuesten Paket.
    retention_100ns: i64,
    /// Optionales RAM-Limit fuer die Nutzdaten (None = nur Zeitlimit).
    max_bytes: Option<usize>,
    /// Gesamtgroesse der Nutzdaten in Bytes.
    bytes: usize,
    /// Gesamtzahl verworfener Pakete (Diagnose).
    dropped: u64,
}

impl SampleRing {
    /// `retention_100ns` ist die Zeitspanne, die maximal gehalten wird.
    pub fn new(retention_100ns: i64) -> Self {
        Self {
            samples: VecDeque::new(),
            retention_100ns: retention_100ns.max(1),
            max_bytes: None,
            bytes: 0,
            dropped: 0,
        }
    }

    /// Setzt die Aufbewahrungsdauer (wirkt sofort auf vorhandene Pakete).
    pub fn set_retention(&mut self, retention_100ns: i64) {
        self.retention_100ns = retention_100ns.max(1);
        self.prune();
    }

    /// Setzt das RAM-Limit (wirkt sofort auf vorhandene Pakete).
    pub fn set_max_bytes(&mut self, max_bytes: Option<usize>) {
        self.max_bytes = max_bytes.map(|b| b.max(1));
        self.prune();
    }

    pub fn push(&mut self, sample: EncodedSample) {
        self.bytes += sample.data.len();
        self.samples.push_back(sample);
        self.prune();
    }

    /// Entfernt alte Pakete. Der neueste Zeitstempel wird nie unterschritten,
    /// daher bleibt der Puffer auch bei Zeitrueckschritt/Neustart stabil.
    /// Zusaetzlich greift das optionale RAM-Limit; das neueste Paket bleibt
    /// immer erhalten, damit ein einzelnes grosses Paket den Ring nicht leert.
    fn prune(&mut self) {
        let Some(newest_pts) = self.samples.back().map(|s| s.pts) else {
            return;
        };
        let cutoff = newest_pts.saturating_sub(self.retention_100ns);
        while let Some(front) = self.samples.front() {
            let too_old = front.pts < cutoff;
            let too_big = self
                .max_bytes
                .is_some_and(|limit| self.bytes > limit && self.samples.len() > 1);
            if too_old || too_big {
                if let Some(old) = self.samples.pop_front() {
                    self.bytes = self.bytes.saturating_sub(old.data.len());
                    self.dropped += 1;
                }
            } else {
                break;
            }
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.bytes = 0;
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[allow(dead_code)]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    #[allow(dead_code)]
    pub fn newest_pts(&self) -> Option<i64> {
        self.samples.back().map(|s| s.pts)
    }

    #[allow(dead_code)]
    pub fn oldest_pts(&self) -> Option<i64> {
        self.samples.front().map(|s| s.pts)
    }

    /// Sucht den Clip-Bereich: Start ist der letzte Keyframe, der auf oder vor
    /// `newest - clip_len` liegt. Gibt es keinen solchen, wird der erste
    /// vorhandene Keyframe genommen (der Clip ist dann kuerzer).
    pub fn find_clip(&self, clip_len_100ns: i64) -> Option<ClipRange> {
        let last = self.samples.back()?;
        let end_pts = last.pts.saturating_add(last.duration.max(1));
        let wanted_start = last.pts.saturating_sub(clip_len_100ns.max(1));

        let mut chosen: Option<usize> = None;
        let mut first_keyframe: Option<usize> = None;
        for (i, s) in self.samples.iter().enumerate() {
            if s.keyframe {
                if first_keyframe.is_none() {
                    first_keyframe = Some(i);
                }
                if s.pts <= wanted_start {
                    chosen = Some(i);
                } else {
                    break;
                }
            }
        }
        let start_idx = chosen.or(first_keyframe)?;
        let start_pts = self.samples[start_idx].pts;
        Some(ClipRange {
            start_idx,
            start_pts,
            end_pts,
            wanted_start_pts: wanted_start,
        })
    }

    /// Kopiert die Videopakete eines Clip-Bereichs.
    pub fn samples_for_clip(&self, clip_len_100ns: i64) -> Option<(Vec<EncodedSample>, ClipRange)> {
        let range = self.find_clip(clip_len_100ns)?;
        let mut out = Vec::with_capacity(self.samples.len() - range.start_idx);
        for s in self.samples.iter().skip(range.start_idx) {
            if s.pts <= range.end_pts {
                out.push(s.clone());
            }
        }
        if out.is_empty() {
            None
        } else {
            Some((out, range))
        }
    }

    /// Audiopakete im Zeitfenster [start_pts, end_pts).
    pub fn audio_for_clip(&self, start_pts: i64, end_pts: i64) -> Vec<EncodedSample> {
        self.samples
            .iter()
            .filter(|s| s.pts >= start_pts && s.pts < end_pts)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pts: i64, key: bool, tag: u8) -> EncodedSample {
        EncodedSample {
            pts,
            duration: 333_333,
            data: vec![tag; 4],
            keyframe: key,
        }
    }

    #[test]
    fn clip_starts_at_keyframe_and_keeps_overshoot() {
        // 1 s GOP, 10 fps (0,1 s pro Sample), 30 s Ringmaterial, 20 s Clip.
        let mut ring = SampleRing::new(300_000_000);
        for i in 0..300 {
            ring.push(sample(i * 1_000_000, i % 10 == 0, 1));
        }
        let (clip, range) = ring.samples_for_clip(20 * 10_000_000).unwrap();
        // Ring behaelt 30 s (ab 26,9 s). Gewuenschter Start ist 9,9 s, der
        // letzte Keyframe davor liegt bei 9,0 s.
        assert_eq!(range.start_pts, 90 * 1_000_000);
        assert_eq!(range.wanted_start_pts, 99 * 1_000_000);
        assert_eq!(clip.len(), 210);
        assert!(clip[0].keyframe);
    }

    #[test]
    fn short_history_uses_first_keyframe() {
        let mut ring = SampleRing::new(300_000_000);
        for i in 0..25 {
            ring.push(sample(i * 1_000_000, i % 10 == 0, 1));
        }
        let (clip, range) = ring.samples_for_clip(20 * 10_000_000).unwrap();
        assert_eq!(range.start_pts, 0);
        assert_eq!(clip.len(), 25);
        let _ = range;
    }

    #[test]
    fn no_keyframe_means_no_clip() {
        let mut ring = SampleRing::new(10_000_000);
        ring.push(sample(0, false, 1));
        ring.push(sample(1_000_000, false, 1));
        assert!(ring.samples_for_clip(5_000_000).is_none());
    }

    #[test]
    fn prune_keeps_retention_window() {
        let mut ring = SampleRing::new(10_000_000);
        for i in 0..100 {
            ring.push(sample(i * 1_000_000, i % 10 == 0, 1));
        }
        // Neuester bei 99 s, Aufbewahrung 10 s => aeltester >= 89 s
        assert_eq!(ring.oldest_pts(), Some(89_000_000));
        assert_eq!(ring.len(), 11);
        assert!(ring.dropped() > 0);
    }

    #[test]
    fn retention_and_byte_limit_apply_live() {
        let mut ring = SampleRing::new(100_000_000);
        for i in 0..100 {
            ring.push(sample(i * 1_000_000, i % 10 == 0, 1));
        }
        assert_eq!(ring.len(), 100);
        // Zeitlimit verkuerzen: neuester bei 99 s, 10 s Aufbewahrung.
        ring.set_retention(10_000_000);
        assert_eq!(ring.oldest_pts(), Some(89_000_000));
        assert_eq!(ring.len(), 11);
        // RAM-Limit: 13 Bytes = 3 Pakete a 4 Bytes + neuestes bleibt.
        ring.set_max_bytes(Some(13));
        assert!(ring.bytes() <= 13);
        assert_eq!(ring.newest_pts(), Some(99_000_000));
        assert_eq!(ring.oldest_pts(), Some(97_000_000));
        // Limit aufheben aendert nichts an bereits verdraengten Paketen.
        ring.set_max_bytes(None);
        assert_eq!(ring.len(), 3);
    }

    #[test]
    fn audio_window_is_half_open() {
        let mut ring = SampleRing::new(100_000_000);
        for i in 0..100 {
            ring.push(sample(i * 1_000_000, false, 2));
        }
        let a = ring.audio_for_clip(10_000_000, 20_000_000);
        assert_eq!(a.len(), 10);
        assert_eq!(a.first().unwrap().pts, 10_000_000);
        assert_eq!(a.last().unwrap().pts, 19_000_000);
    }
}
