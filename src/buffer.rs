//! Ring buffer for already encoded packets (video and audio).
//!
//! Nothing is re-encoded: the encoder runs continuously and stores finished
//! frames/packets here. For a clip, only the matching packets are copied out
//! and written to an MP4 file.

use std::collections::VecDeque;

/// One encoded packet with a timestamp in 100 ns units.
#[derive(Debug, Clone)]
pub struct EncodedSample {
    /// Presentation time (100 ns, QPC time base).
    pub pts: i64,
    /// Duration in 100 ns.
    pub duration: i64,
    /// Finished payload (video: AVCC/length prefixes, audio: raw AAC frame).
    pub data: Vec<u8>,
    /// Video only: is this frame a keyframe (IDR)?
    pub keyframe: bool,
    /// Audio only: peak of the system sound / microphone PCM block (0.0..1.0).
    pub audio_system_peak: f32,
    pub audio_mic_peak: f32,
}

/// Result of the clip selection from the video ring.
#[derive(Debug, Clone)]
pub struct ClipRange {
    /// Index of the first sample in the ring.
    pub start_idx: usize,
    /// PTS of the first sample.
    pub start_pts: i64,
    /// End of the clip (PTS of the last frame + its duration).
    pub end_pts: i64,
    /// Requested start (informational only; the real start is the keyframe before it).
    #[allow(dead_code)]
    pub wanted_start_pts: i64,
}

pub struct SampleRing {
    samples: VecDeque<EncodedSample>,
    /// Maximum retention time in 100 ns from the newest packet.
    retention_100ns: i64,
    /// Optional RAM limit for the payload (None = time limit only).
    max_bytes: Option<usize>,
    /// Total payload size in bytes.
    bytes: usize,
    /// Total number of dropped packets (diagnostics).
    dropped: u64,
}

impl SampleRing {
    /// `retention_100ns` is the maximum time span that is kept.
    pub fn new(retention_100ns: i64) -> Self {
        Self {
            samples: VecDeque::new(),
            retention_100ns: retention_100ns.max(1),
            max_bytes: None,
            bytes: 0,
            dropped: 0,
        }
    }

    /// Sets the retention time (takes effect immediately on existing packets).
    pub fn set_retention(&mut self, retention_100ns: i64) {
        self.retention_100ns = retention_100ns.max(1);
        self.prune();
    }

    /// Sets the RAM limit (takes effect immediately on existing packets).
    pub fn set_max_bytes(&mut self, max_bytes: Option<usize>) {
        self.max_bytes = max_bytes.map(|b| b.max(1));
        self.prune();
    }

    pub fn push(&mut self, sample: EncodedSample) {
        self.bytes += sample.data.len();
        self.samples.push_back(sample);
        self.prune();
    }

    /// Removes old packets. The newest timestamp is never undercut,
    /// so the buffer stays stable even on time rollback/restart.
    /// In addition the optional RAM limit applies; the newest packet is
    /// always kept so that one large packet does not empty the ring.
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

    /// True when the ring holds at least the full requested clip length.
    pub fn covers_clip(&self, clip_len_100ns: i64) -> bool {
        let want = clip_len_100ns.max(1);
        self.find_clip(want)
            .is_some_and(|r| r.end_pts.saturating_sub(r.start_pts) >= want)
    }

    /// Finds the clip range: the start is the last keyframe at or before
    /// `newest - clip_len`. If there is none, the first available keyframe is
    /// used (the clip is then shorter).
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

    /// Copies the video packets of a clip range.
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

    /// Audio packets in the time window [start_pts, end_pts).
    pub fn audio_for_clip(&self, start_pts: i64, end_pts: i64) -> Vec<EncodedSample> {
        self.samples
            .iter()
            .filter(|s| s.pts >= start_pts && s.pts < end_pts)
            .cloned()
            .collect()
    }

    /// Audio packets for a video window `[start_pts, end_pts)`, trimmed to the
    /// video duration. Returns `partial = true` when the ring does not cover
    /// the whole window (old audio ring too short), so the caller can log
    /// "partial audio".
    pub fn audio_for_clip_window(
        &self,
        start_pts: i64,
        end_pts: i64,
        audio_frame_duration: i64,
    ) -> (Vec<EncodedSample>, bool) {
        let duration = end_pts.saturating_sub(start_pts).max(0);
        let frame = audio_frame_duration.max(1);
        let mut out = self.audio_for_clip(start_pts, end_pts);
        if out.is_empty() {
            // No audio frame in the window: partial only when the ring has
            // audio at all (for example only older or newer packets).
            let partial = duration > 0 && !self.is_empty();
            return (out, partial);
        }
        let first = out[0].pts;
        let last_end = out
            .last()
            .map(|s| s.pts.saturating_add(s.duration.max(1)))
            .unwrap_or(end_pts);
        // Two AAC frames of tolerance at start and end. AAC timestamps
        // jitter by one to two frames, so a ring that covers the window must
        // not be reported as partial.
        let tolerance = frame.saturating_mul(2);
        let partial = first > start_pts.saturating_add(tolerance)
            || last_end.saturating_add(tolerance) < end_pts;
        let max_frames = ((duration + frame - 1) / frame).max(0) as usize;
        if out.len() > max_frames {
            out.truncate(max_frames);
        }
        (out, partial)
    }
}

/// Drop policy for the bridge rings kept after a profile switch: the fallback
/// is released as soon as a clip was saved from it or the new ring holds a
/// full clip. Nothing of the old rings stays allocated after that.
pub fn should_release_fallback(used_for_save: bool, primary_covers_max_clip: bool) -> bool {
    used_for_save || primary_covers_max_clip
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
            audio_system_peak: 0.0,
            audio_mic_peak: 0.0,
        }
    }

    #[test]
    fn clip_starts_at_keyframe_and_keeps_overshoot() {
        // 1 s GOP, 10 fps (0.1 s per sample), 30 s ring material, 20 s clip.
        let mut ring = SampleRing::new(300_000_000);
        for i in 0..300 {
            ring.push(sample(i * 1_000_000, i % 10 == 0, 1));
        }
        let (clip, range) = ring.samples_for_clip(20 * 10_000_000).unwrap();
        // Ring keeps 30 s (from 26.9 s). Requested start is 9.9 s, the last
        // keyframe before it is at 9.0 s.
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
        // Newest at 99 s, retention 10 s => oldest >= 89 s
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
        // Shorten the time limit: newest at 99 s, 10 s retention.
        ring.set_retention(10_000_000);
        assert_eq!(ring.oldest_pts(), Some(89_000_000));
        assert_eq!(ring.len(), 11);
        // RAM limit: 13 bytes = 3 packets of 4 bytes + newest stays.
        ring.set_max_bytes(Some(13));
        assert!(ring.bytes() <= 13);
        assert_eq!(ring.newest_pts(), Some(99_000_000));
        assert_eq!(ring.oldest_pts(), Some(97_000_000));
        // Removing the limit does not bring back already evicted packets.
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

    const AAC_FRAME: i64 = 213_333;

    fn audio_ring_from(start: i64, end: i64) -> SampleRing {
        let mut ring = SampleRing::new(40 * 10_000_000);
        let mut pts = start;
        while pts < end {
            let mut a = sample(pts, true, 2);
            a.duration = AAC_FRAME;
            a.audio_system_peak = 0.25;
            ring.push(a);
            pts += AAC_FRAME;
        }
        ring
    }

    #[test]
    fn bridge_clip_muxes_old_audio_ring_for_old_video_window() {
        // Old video ring after a profile switch: 20 s clip window.
        let mut video = SampleRing::new(32 * 10_000_000);
        for i in 0..320 {
            let mut s = sample(i * 1_000_000, i % 10 == 0, 1);
            s.duration = 1_000_000;
            video.push(s);
        }
        let (_, range) = video.samples_for_clip(20 * 10_000_000).unwrap();
        let video_len = range.end_pts - range.start_pts;
        // Old audio ring holds audio on the same QPC time base.
        let old_audio = audio_ring_from(range.start_pts, range.end_pts + AAC_FRAME);
        let (samples, partial) =
            old_audio.audio_for_clip_window(range.start_pts, range.end_pts, AAC_FRAME);
        assert!(!samples.is_empty(), "bridge clip must get audio");
        assert!(!partial, "old audio ring covers the old video window");
        let first = samples.first().unwrap().pts;
        let last = samples.last().unwrap();
        assert!(first >= range.start_pts);
        assert!(last.pts < range.end_pts);
        let audio_len = samples.len() as i64 * AAC_FRAME;
        assert!(audio_len <= video_len + AAC_FRAME);
        assert!(audio_len >= video_len - 2 * AAC_FRAME);
        assert!(samples.iter().any(|s| s.audio_system_peak > 0.0));
    }

    #[test]
    fn bridge_clip_marks_short_old_audio_ring_as_partial() {
        let mut video = SampleRing::new(32 * 10_000_000);
        for i in 0..320 {
            let mut s = sample(i * 1_000_000, i % 10 == 0, 1);
            s.duration = 1_000_000;
            video.push(s);
        }
        let (_, range) = video.samples_for_clip(20 * 10_000_000).unwrap();
        // Old audio ring starts 5 s after the video window starts.
        let short_audio =
            audio_ring_from(range.start_pts + 5 * 10_000_000, range.end_pts + AAC_FRAME);
        let (samples, partial) =
            short_audio.audio_for_clip_window(range.start_pts, range.end_pts, AAC_FRAME);
        assert!(partial, "short old audio ring must be reported as partial");
        assert!(!samples.is_empty(), "available audio part is still used");
        assert!(samples.first().unwrap().pts >= range.start_pts + 5 * 10_000_000);
    }

    #[test]
    fn audio_for_clip_window_without_audio_is_not_partial() {
        let empty = SampleRing::new(10_000_000);
        let (samples, partial) = empty.audio_for_clip_window(0, 10_000_000, AAC_FRAME);
        assert!(samples.is_empty());
        assert!(!partial);
    }

    #[test]
    fn aac_jitter_within_two_frames_is_not_partial() {
        // Audio starts one to two AAC frames after the video window start and
        // ends one frame early: this is normal AAC jitter, not a short ring.
        let start = 1_000_000_000i64;
        let end = start + 25 * 10_000_000;
        for offset_frames in 0..=2 {
            let ring = audio_ring_from(
                start + offset_frames * AAC_FRAME,
                end - AAC_FRAME,
            );
            let (samples, partial) = ring.audio_for_clip_window(start, end, AAC_FRAME);
            assert!(!samples.is_empty());
            assert!(
                !partial,
                "offset {offset_frames} AAC frames must not be reported as partial"
            );
        }
    }

    #[test]
    fn audio_ring_clearly_shorter_is_partial() {
        let start = 1_000_000_000i64;
        let end = start + 25 * 10_000_000;
        let ring = audio_ring_from(start + 5 * AAC_FRAME, end);
        let (samples, partial) = ring.audio_for_clip_window(start, end, AAC_FRAME);
        assert!(!samples.is_empty());
        assert!(partial, "a gap of 5 AAC frames must be partial");
    }

    #[test]
    fn fallback_is_released_after_save_or_when_new_ring_is_full() {
        assert!(should_release_fallback(true, false));
        assert!(should_release_fallback(false, true));
        assert!(should_release_fallback(true, true));
        assert!(!should_release_fallback(false, false));
    }
}
