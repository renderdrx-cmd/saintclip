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
    /// Video only: the captured frame was black/empty (no picture).
    pub black: bool,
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

/// One packet reference inside the ring's byte block. No payload allocation
/// per packet: all payload bytes live in one contiguous arena.
#[derive(Clone, Copy)]
struct Slot {
    pts: i64,
    duration: i64,
    start: usize,
    len: usize,
    keyframe: bool,
    audio_system_peak: f32,
    audio_mic_peak: f32,
    black: bool,
}

#[derive(Clone)]
pub struct SampleRing {
    slots: VecDeque<Slot>,
    /// Payload of all live packets in one block (the arena).
    data: Vec<u8>,
    /// Bytes at the start of `data` that are no longer referenced.
    head: usize,
    /// Maximum retention time in 100 ns from the newest packet.
    retention_100ns: i64,
    /// Optional RAM limit for the payload (None = time limit only).
    max_bytes: Option<usize>,
    /// Total payload size in bytes.
    bytes: usize,
    /// Total number of dropped packets (diagnostics).
    dropped: u64,
    /// Number of packets dropped because the RAM limit was reached (not time).
    byte_pruned: u64,
}

impl SampleRing {
    /// `retention_100ns` is the maximum time span that is kept.
    pub fn new(retention_100ns: i64) -> Self {
        Self {
            slots: VecDeque::new(),
            data: Vec::new(),
            head: 0,
            retention_100ns: retention_100ns.max(1),
            max_bytes: None,
            bytes: 0,
            dropped: 0,
            byte_pruned: 0,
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

    /// Allocated bytes of the single payload block (diagnostics).
    pub fn arena_capacity(&self) -> usize {
        self.data.capacity()
    }

    /// Number of live packet slots (diagnostics).
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Moves live payload bytes to the front of the block and releases the
    /// dead prefix for reuse.
    fn compact(&mut self) {
        if self.head == 0 {
            return;
        }
        let live = self.data.len().saturating_sub(self.head);
        self.data.copy_within(self.head.., 0);
        self.data.truncate(live);
        for slot in self.slots.iter_mut() {
            slot.start = slot.start.saturating_sub(self.head);
        }
        self.head = 0;
    }

    /// Makes room for `len` more payload bytes in the fixed-size block.
    /// The block is allocated once to the RAM limit; dead bytes are reused by
    /// compacting, not by growing beyond the limit.
    fn reserve_for(&mut self, len: usize) {
        let live = self.data.len().saturating_sub(self.head);
        let target = self.max_bytes.map(|limit| limit.max(len));
        let need_compact = match target {
            Some(target) => self.data.len().saturating_add(len) > self.data.capacity()
                || live.saturating_add(len) > target,
            None => self.data.len().saturating_add(len) > self.data.capacity(),
        };
        if need_compact {
            self.compact();
            let live = self.data.len();
            let need = live.saturating_add(len);
            if need > self.data.capacity() {
                match target {
                    Some(target) => {
                        let want = target.max(need);
                        self.data.reserve_exact(want - self.data.capacity());
                    }
                    None => self.data.reserve(len),
                }
            }
        }
    }

    pub fn push(&mut self, sample: EncodedSample) {
        let len = sample.data.len();
        // Drop old packets before copying so the new packet fits into the block.
        let cutoff = sample.pts.saturating_sub(self.retention_100ns);
        let mut hit_bytes = false;
        while let Some(front) = self.slots.front() {
            let too_old = front.pts < cutoff;
            let too_big = self.max_bytes.is_some_and(|limit| {
                self.bytes.saturating_add(len) > limit && !self.slots.is_empty()
            });
            if too_old || too_big {
                if too_big && !too_old {
                    hit_bytes = true;
                }
                if let Some(old) = self.slots.pop_front() {
                    self.bytes = self.bytes.saturating_sub(old.len);
                    self.dropped += 1;
                    self.head = old.start.saturating_add(old.len);
                }
            } else {
                break;
            }
        }
        if hit_bytes {
            self.byte_pruned += 1;
        }
        self.reserve_for(len);
        let start = self.data.len();
        self.data.extend_from_slice(&sample.data);
        self.bytes = self.bytes.saturating_add(len);
        self.slots.push_back(Slot {
            pts: sample.pts,
            duration: sample.duration,
            start,
            len,
            keyframe: sample.keyframe,
            audio_system_peak: sample.audio_system_peak,
            audio_mic_peak: sample.audio_mic_peak,
            black: sample.black,
        });
        self.prune();
    }

    /// Removes old packets. The newest timestamp is never undercut,
    /// so the buffer stays stable even on time rollback/restart.
    /// In addition the optional RAM limit applies; the newest packet is
    /// always kept so that one large packet does not empty the ring.
    fn prune(&mut self) {
        let Some(newest_pts) = self.slots.back().map(|s| s.pts) else {
            return;
        };
        let cutoff = newest_pts.saturating_sub(self.retention_100ns);
        let mut hit_bytes = false;
        while let Some(front) = self.slots.front() {
            let too_old = front.pts < cutoff;
            let too_big = self
                .max_bytes
                .is_some_and(|limit| self.bytes > limit && self.slots.len() > 1);
            if too_old || too_big {
                if too_big && !too_old {
                    hit_bytes = true;
                }
                let old = self.slots.pop_front();
                if let Some(old) = old {
                    self.bytes = self.bytes.saturating_sub(old.len);
                    self.dropped += 1;
                    self.head = old.start.saturating_add(old.len);
                }
            } else {
                break;
            }
        }
        if hit_bytes {
            self.byte_pruned += 1;
        }
    }

    fn materialize(&self, slot: &Slot) -> EncodedSample {
        let end = slot.start.saturating_add(slot.len).min(self.data.len());
        let start = slot.start.min(end);
        EncodedSample {
            pts: slot.pts,
            duration: slot.duration,
            data: self.data[start..end].to_vec(),
            keyframe: slot.keyframe,
            audio_system_peak: slot.audio_system_peak,
            audio_mic_peak: slot.audio_mic_peak,
            black: slot.black,
        }
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        // Release the block itself: a cleared ring must not keep its memory.
        self.data = Vec::new();
        self.head = 0;
        self.bytes = 0;
        self.byte_pruned = 0;
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Number of times packets were dropped because of the RAM limit.
    pub fn byte_pruned(&self) -> u64 {
        self.byte_pruned
    }

    pub fn max_bytes(&self) -> Option<usize> {
        self.max_bytes
    }

    #[allow(dead_code)]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    #[allow(dead_code)]
    pub fn newest_pts(&self) -> Option<i64> {
        self.slots.back().map(|s| s.pts)
    }

    #[allow(dead_code)]
    pub fn oldest_pts(&self) -> Option<i64> {
        self.slots.front().map(|s| s.pts)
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
        let last = self.slots.back()?;
        let end_pts = last.pts.saturating_add(last.duration.max(1));
        let wanted_start = last.pts.saturating_sub(clip_len_100ns.max(1));

        let mut chosen: Option<usize> = None;
        let mut first_keyframe: Option<usize> = None;
        for (i, s) in self.slots.iter().enumerate() {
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
        let start_pts = self.slots[start_idx].pts;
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
        let mut out = Vec::with_capacity(self.slots.len() - range.start_idx);
        for s in self.slots.iter().skip(range.start_idx) {
            if s.pts <= range.end_pts {
                out.push(self.materialize(s));
            }
        }
        if out.is_empty() {
            None
        } else {
            Some((out, range))
        }
    }

    /// Audio packets in the time window [start_pts, end_pts).
    #[allow(dead_code)]
    pub fn audio_for_clip(&self, start_pts: i64, end_pts: i64) -> Vec<EncodedSample> {
        self.slots
            .iter()
            .filter(|s| s.pts >= start_pts && s.pts < end_pts)
            .map(|s| self.materialize(s))
            .collect()
    }

    /// Audio packets for a video window `[start_pts, end_pts)`, trimmed to the
    /// video duration. Returns `partial = true` only when the audio ring is
    /// honestly shorter than the video window, so the caller can log
    /// "partial audio".
    ///
    /// AAC timestamps jitter by one to two frames and the audio capture adds a
    /// small latency. Therefore:
    /// - the selection window is aligned to the audio ring's own time base
    ///   (`offset` between audio and video ring end), so a constant PTS offset
    ///   between the two rings does not cut frames at the start or the end;
    /// - a shortfall of up to [`AAC_JITTER_TOLERANCE_FRAMES`] frames counts as
    ///   full coverage, not as partial audio.
    pub fn audio_for_clip_window(
        &self,
        start_pts: i64,
        end_pts: i64,
        audio_frame_duration: i64,
    ) -> (Vec<EncodedSample>, bool) {
        let duration = end_pts.saturating_sub(start_pts).max(0);
        let frame = audio_frame_duration.max(1);
        if duration == 0 || self.slots.is_empty() {
            return (Vec::new(), false);
        }
        let tolerance = frame.saturating_mul(AAC_JITTER_TOLERANCE_FRAMES);
        let ring_first = self
            .slots
            .front()
            .map(|s| s.pts)
            .unwrap_or(start_pts);
        let ring_last_end = self
            .slots
            .back()
            .map(|s| s.pts.saturating_add(s.duration.max(frame)))
            .unwrap_or(end_pts);
        // PTS offset between the audio ring and the video ring. Align the
        // selection window to the audio ring's time base; the output keeps
        // the available frames for exactly the video duration.
        let offset = ring_last_end.saturating_sub(end_pts);
        let aligned_start = start_pts.saturating_add(offset);
        let aligned_end = end_pts.saturating_add(offset);
        let mut out: Vec<EncodedSample> = self
            .slots
            .iter()
            .filter(|s| {
                let s_end = s.pts.saturating_add(s.duration.max(1));
                s_end > aligned_start && s.pts < aligned_end
            })
            .map(|s| self.materialize(s))
            .collect();
        let max_frames = ((duration + frame - 1) / frame).max(0) as usize;
        if out.len() > max_frames {
            out.truncate(max_frames);
        }
        if out.is_empty() {
            // No audio frame in the window: partial only when the ring has
            // audio at all (for example only older or newer packets).
            return (out, true);
        }
        // Partial means the ring is honestly shorter than the video window.
        // The ring span does not depend on a constant PTS offset between the
        // audio and the video ring. The end gap catches audio that stops too
        // early (for example a frozen bridge ring from long ago).
        let ring_span = ring_last_end.saturating_sub(ring_first);
        let end_gap = end_pts.saturating_sub(ring_last_end);
        let partial =
            ring_span.saturating_add(tolerance) < duration || end_gap > tolerance;
        (out, partial)
    }
}

/// Up to this many AAC frames of missing audio (jitter plus capture latency,
/// about 170 ms at 48 kHz) are not reported as partial audio.
pub const AAC_JITTER_TOLERANCE_FRAMES: i64 = 8;

/// Drop policy for the bridge rings kept after a profile switch: the fallback
/// is released as soon as a clip was saved from it or the new ring holds a
/// full clip. Nothing of the old rings stays allocated after that.
pub fn should_release_fallback(used_for_save: bool, primary_covers_max_clip: bool) -> bool {
    used_for_save || primary_covers_max_clip
}

/// Policy for a profile switch while an older bridge ring already exists.
/// A partly filled ring does not replace a full older bridge (it is dropped
/// instead), so at most one old ring pair is alive at any time.
#[allow(dead_code)]
pub fn keep_switched_bridge(has_fallback: bool, old_video_covers_clip: bool) -> bool {
    !has_fallback || old_video_covers_clip
}

/// Ownership of the two bridge rings (video + audio) kept from before a
/// profile switch. The slot owns both rings together: installing a new pair
/// hands the previous pair back to the caller, taking the pair empties the
/// slot. No ring is ever copied, kept twice, or dropped twice.
#[derive(Default)]
pub struct BridgeRings {
    video: Option<SampleRing>,
    audio: Option<SampleRing>,
    audio_mic: Option<SampleRing>,
}

impl BridgeRings {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.video.is_none() && self.audio.is_none() && self.audio_mic.is_none()
    }

    /// The video ring and the main audio ring, or `None` when empty.
    pub fn pair(&self) -> Option<(&SampleRing, &SampleRing)> {
        match (&self.video, &self.audio) {
            (Some(v), Some(a)) => Some((v, a)),
            _ => None,
        }
    }

    /// The microphone ring when the bridge holds two audio tracks.
    pub fn audio_mic(&self) -> Option<&SampleRing> {
        self.audio_mic.as_ref()
    }

    /// Total payload bytes held by the bridge rings (diagnostics).
    #[allow(dead_code)]
    pub fn bytes(&self) -> usize {
        self.video.as_ref().map(|r| r.bytes()).unwrap_or(0)
            + self.audio.as_ref().map(|r| r.bytes()).unwrap_or(0)
            + self.audio_mic.as_ref().map(|r| r.bytes()).unwrap_or(0)
    }

    /// Installs a new ring pair. Returns the previous pair, if any, so the
    /// caller owns it and can drop it right away (and log the release).
    #[cfg(test)]
    pub fn install(
        &mut self,
        video: SampleRing,
        audio: SampleRing,
    ) -> Option<(SampleRing, SampleRing)> {
        self.install_tracks(video, audio, None)
    }

    /// Installs a ring triple (video, main audio, optional microphone track).
    pub fn install_tracks(
        &mut self,
        video: SampleRing,
        audio: SampleRing,
        audio_mic: Option<SampleRing>,
    ) -> Option<(SampleRing, SampleRing)> {
        let previous = match (self.video.take(), self.audio.take()) {
            (Some(v), Some(a)) => Some((v, a)),
            _ => None,
        };
        self.audio_mic = None;
        self.video = Some(video);
        self.audio = Some(audio);
        self.audio_mic = audio_mic;
        previous
    }

    /// Takes the ring pair out; the slot is empty afterwards. `None` when
    /// nothing was stored, so a double release never drops anything twice.
    #[allow(dead_code)]
    pub fn take(&mut self) -> Option<(SampleRing, SampleRing)> {
        self.audio_mic = None;
        match (self.video.take(), self.audio.take()) {
            (Some(v), Some(a)) => Some((v, a)),
            _ => None,
        }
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
            audio_system_peak: 0.0,
            audio_mic_peak: 0.0,
            black: false,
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
        // The selection window is aligned to the audio ring's PTS, so a
        // frame may start slightly before the video start or end; the frame
        // count stays within one AAC frame of the video duration.
        assert!(first <= range.start_pts + AAC_JITTER_TOLERANCE_FRAMES * AAC_FRAME);
        assert!(last.pts < range.end_pts + AAC_JITTER_TOLERANCE_FRAMES * AAC_FRAME);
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
    fn aac_jitter_within_tolerance_is_not_partial() {
        // Audio starts up to 4 AAC frames after the video window start and
        // ends early: normal AAC jitter, not a short ring.
        let start = 1_000_000_000i64;
        let end = start + 25 * 10_000_000;
        assert!(AAC_JITTER_TOLERANCE_FRAMES >= 4);
        for offset_frames in 0..=4 {
            let ring = audio_ring_from(
                start + offset_frames * AAC_FRAME,
                end + offset_frames * AAC_FRAME,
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
    fn audio_pts_offset_between_rings_is_not_partial() {
        // The audio ring has a constant PTS offset of 500 ms against the
        // video ring, but holds the full clip length. This is not partial.
        let start = 1_000_000_000i64;
        let end = start + 25 * 10_000_000;
        let offset = 23 * AAC_FRAME;
        let ring = audio_ring_from(start + offset, end + offset);
        let (samples, partial) = ring.audio_for_clip_window(start, end, AAC_FRAME);
        assert!(!samples.is_empty());
        assert!(!partial, "a constant PTS offset must not be partial audio");
        let expected = (25 * 10_000_000 + AAC_FRAME - 1) / AAC_FRAME;
        assert_eq!(samples.len() as i64, expected);
    }

    #[test]
    fn audio_ring_clearly_shorter_is_partial() {
        let start = 1_000_000_000i64;
        let end = start + 25 * 10_000_000;
        // The ring misses 20 AAC frames (~0.43 s) at the start.
        let ring = audio_ring_from(start + 20 * AAC_FRAME, end + AAC_FRAME);
        let (samples, partial) = ring.audio_for_clip_window(start, end, AAC_FRAME);
        assert!(!samples.is_empty());
        assert!(partial, "a gap of 20 AAC frames must be partial");
    }

    #[test]
    fn audio_ring_that_stops_early_is_partial() {
        let start = 1_000_000_000i64;
        let end = start + 25 * 10_000_000;
        // Ring ends 0.5 s before the video window ends.
        let ring = audio_ring_from(start, end - 23 * AAC_FRAME);
        let (_, partial) = ring.audio_for_clip_window(start, end, AAC_FRAME);
        assert!(partial, "audio that stops well before the clip end is partial");
    }

    #[test]
    fn fallback_is_released_after_save_or_when_new_ring_is_full() {
        assert!(should_release_fallback(true, false));
        assert!(should_release_fallback(false, true));
        assert!(should_release_fallback(true, true));
        assert!(!should_release_fallback(false, false));
    }

    #[test]
    fn rapid_switch_does_not_replace_full_bridge_with_partial_ring() {
        assert!(keep_switched_bridge(false, false));
        assert!(keep_switched_bridge(true, true));
        assert!(!keep_switched_bridge(true, false));
    }

    fn video_ring_from(secs_from: i64, secs_to: i64) -> SampleRing {
        let mut ring = SampleRing::new(60 * 10_000_000);
        let mut i = secs_from;
        while i < secs_to * 10 {
            let mut s = sample(i * 1_000_000, i % 10 == 0, 1);
            s.duration = 1_000_000;
            s.data = vec![1u8; 64];
            ring.push(s);
            i += 1;
        }
        ring
    }

    #[test]
    fn bridge_rings_have_single_owner_and_no_double_drop() {
        let mut bridge = BridgeRings::new();
        assert!(bridge.is_empty());
        assert!(bridge.pair().is_none());
        assert!(bridge.take().is_none());

        let v1 = video_ring_from(0, 10);
        let a1 = audio_ring_from(0, 10 * 10_000_000);
        let v1_bytes = v1.bytes();
        assert!(v1_bytes > 0);
        assert!(bridge.install(v1, a1).is_none());
        assert!(!bridge.is_empty());
        let (v, a) = bridge.pair().expect("pair present");
        assert!(v.bytes() > 0 && a.bytes() > 0);

        // Installing a second pair hands the first pair back exactly once.
        let v2 = video_ring_from(0, 20);
        let a2 = audio_ring_from(0, 10 * 10_000_000);
        let old = bridge.install(v2, a2).expect("previous pair returned");
        assert_eq!(old.0.bytes(), v1_bytes);
        assert!(bridge.pair().is_some());

        // Taking the current pair empties the slot; a second take is a no-op.
        let taken = bridge.take().expect("pair taken");
        assert!(taken.0.bytes() > 0);
        assert!(bridge.is_empty());
        assert!(bridge.take().is_none());
    }

    #[test]
    fn twenty_profile_switches_keep_at_most_one_bridge_pair() {
        let mut bridge = BridgeRings::new();
        let mut dropped = 0usize;
        for n in 0..20i64 {
            let old_video = video_ring_from(n * 10, n * 10 + 10);
            let old_audio = audio_ring_from(n * 10 * 10_000_000, (n * 10 + 10) * 10_000_000);
            if let Some(old) = bridge.install(old_video, old_audio) {
                // Explicit drop: the previous rings are released right here.
                drop(old);
                dropped += 1;
            }
            // At most one video and one audio ring are alive in the bridge.
            assert!(bridge.pair().is_some());
        }
        assert_eq!(dropped, 19);
        let last = bridge.take().expect("last bridge pair");
        drop(last);
        assert!(bridge.is_empty());
    }

    fn frame(pts: i64, keyframe: bool, bytes: usize) -> EncodedSample {
        let mut s = sample(pts, keyframe, 1);
        s.duration = 166_666;
        s.data.resize(bytes.max(1), 1);
        s
    }

    #[test]
    fn buffer_fills_and_then_covers_clip() {
        // 60 fps, keyframe every second, retention 32 s.
        let mut ring = SampleRing::new(32 * 10_000_000);
        let mut i = 0i64;
        while i * 166_666 < 20 * 10_000_000 {
            ring.push(frame(i * 166_666, i % 60 == 0, 1));
            i += 1;
        }
        assert!(!ring.covers_clip(30 * 10_000_000));
        while i * 166_666 < 36 * 10_000_000 {
            ring.push(frame(i * 166_666, i % 60 == 0, 1));
            i += 1;
        }
        assert!(ring.covers_clip(30 * 10_000_000));
    }

    #[test]
    fn clip_longer_than_buffer_is_short_and_starts_at_keyframe() {
        // Buffer holds 10 s, requested clip is 30 s.
        let mut ring = SampleRing::new(10 * 10_000_000);
        for sec in 0..20i64 {
            ring.push(frame(sec * 10_000_000, true, 4));
        }
        assert!(!ring.covers_clip(30 * 10_000_000));
        let (samples, range) = ring.samples_for_clip(30 * 10_000_000).unwrap();
        let secs = (range.end_pts - range.start_pts) as f64 / 10_000_000.0;
        assert!(secs < 30.0);
        assert!(samples[0].keyframe);
        assert_eq!(samples[0].pts, ring.oldest_pts().unwrap());
        assert_eq!(
            samples.last().unwrap().pts + samples.last().unwrap().duration,
            range.end_pts
        );
    }

    #[test]
    fn save_right_after_start_is_a_clean_short_clip() {
        // Only 3 s of material exist, the hotkey asks for 30 s.
        let mut ring = SampleRing::new(32 * 10_000_000);
        let mut i = 0i64;
        while i * 166_666 <= 3 * 10_000_000 {
            ring.push(frame(i * 166_666, i % 60 == 0, 1));
            i += 1;
        }
        let (samples, range) = ring.samples_for_clip(30 * 10_000_000).unwrap();
        let secs = (range.end_pts - range.start_pts) as f64 / 10_000_000.0;
        assert!((secs - 3.0).abs() < 0.05);
        assert!(samples.first().unwrap().keyframe);
        // The last frame is fully inside the clip (no cut at the end).
        let last = samples.last().unwrap();
        assert!(last.pts + last.duration <= range.end_pts + 1);
        assert_eq!(samples.len(), ring.len());
    }

    #[test]
    fn timestamp_gap_does_not_break_clip_selection() {
        // Encoder gap of 20 s between 5 s and 25 s, then 5 s more material.
        let mut ring = SampleRing::new(40 * 10_000_000);
        for pts in [0i64, 10_000_000, 20_000_000, 30_000_000, 40_000_000, 50_000_000] {
            ring.push(frame(pts, true, 4));
        }
        for sec in 25..=30i64 {
            ring.push(frame(sec * 10_000_000, true, 4));
        }
        let (samples, range) = ring.samples_for_clip(30 * 10_000_000).unwrap();
        assert!(samples[0].keyframe);
        assert_eq!(samples[0].pts, 0);
        assert_eq!(
            samples.last().unwrap().pts + samples.last().unwrap().duration,
            range.end_pts
        );
        assert!(range.end_pts - range.start_pts >= 30 * 10_000_000);
    }

    #[test]
    fn arena_reuses_dead_bytes_in_one_fixed_block() {
        let mut ring = SampleRing::new(10 * 10_000_000);
        ring.set_max_bytes(Some(4096));
        for i in 0..200i64 {
            // Keyframes every 4 ms so the retained 8 ms still hold one.
            ring.push(frame(i * 1_000_000, i % 4 == 0, 512));
            assert!(ring.bytes() <= 4096, "payload limit exceeded");
            assert!(ring.arena_capacity() <= 4096, "arena grew beyond the limit");
        }
        // Only recent packets stay, data still intact after compaction.
        assert!(ring.len() <= 8);
        assert!(ring.len() >= 2);
        let (samples, _) = ring.samples_for_clip(10 * 10_000_000).unwrap();
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|s| s.data.len() == 512));
        // clear() releases the block itself.
        ring.clear();
        assert_eq!(ring.bytes(), 0);
        assert_eq!(ring.arena_capacity(), 0);
    }

    #[test]
    fn byte_limit_drops_are_reported_and_oldest_keyframe_remains() {
        let mut ring = SampleRing::new(60 * 10_000_000);
        for sec in 0..20i64 {
            ring.push(frame(sec * 10_000_000, true, 100));
        }
        assert_eq!(ring.byte_pruned(), 0);
        ring.set_max_bytes(Some(450));
        assert!(ring.bytes() <= 450);
        assert!(ring.byte_pruned() > 0);
        assert!(ring.oldest_pts().unwrap() > 0);
    }
}
