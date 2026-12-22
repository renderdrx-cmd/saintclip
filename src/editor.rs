//! Local clip editor: trim (stream copy/remux or hardware re-encode),
//! slow motion, and burned-in text/stickers. No network, no new libraries.
//!
//! The pure parts (trim planning, MP4 demux/remux, naming, pixel text and
//! sticker rendering, PCM stretching) have no Windows dependencies and are
//! unit tested. The re-encode path uses the existing Media Foundation
//! hardware encoder and AAC encoder.

use crate::mp4::{
    build_mp4, Mp4AudioInput, Mp4VideoInput, AAC_LC_48K_MONO_ASC, AAC_LC_48K_STEREO_ASC,
    AAC_SAMPLES_PER_FRAME,
};
use crate::util::file_timestamp;
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const TRIM_SUFFIX: &str = "_trim";
/// A start position within this distance to a keyframe counts as aligned.
pub const KEYFRAME_TOLERANCE_US: i64 = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Normal,
    Half,
    Quarter,
}

impl Speed {
    pub fn multiplier(self) -> f64 {
        match self {
            Speed::Normal => 1.0,
            Speed::Half => 0.5,
            Speed::Quarter => 0.25,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Speed::Normal => "Normal",
            Speed::Half => "0.5x",
            Speed::Quarter => "0.25x",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSize {
    Small,
    Medium,
    Large,
}

impl TextSize {
    pub fn label(self) -> &'static str {
        match self {
            TextSize::Small => "Small",
            TextSize::Medium => "Medium",
            TextSize::Large => "Large",
        }
    }
    pub fn factor(self) -> f32 {
        match self {
            TextSize::Small => 1.0,
            TextSize::Medium => 1.6,
            TextSize::Large => 2.6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextColor {
    White,
    Black,
}

impl TextColor {
    pub fn label(self) -> &'static str {
        match self {
            TextColor::White => "White",
            TextColor::Black => "Black",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sticker {
    None,
    Circle,
    Square,
    Cross,
    Star,
}

impl Sticker {
    pub fn label(self) -> &'static str {
        match self {
            Sticker::None => "None",
            Sticker::Circle => "Circle",
            Sticker::Square => "Square",
            Sticker::Cross => "Cross",
            Sticker::Star => "Star",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditOptions {
    pub speed: Speed,
    /// Empty = no text.
    pub text: String,
    /// Center of the text/sticker in normalized video coordinates (0..1).
    pub pos: (f32, f32),
    pub size: TextSize,
    pub color: TextColor,
    pub sticker: Sticker,
}

impl Default for EditOptions {
    fn default() -> Self {
        Self {
            speed: Speed::Normal,
            text: String::new(),
            pos: (0.5, 0.78),
            size: TextSize::Medium,
            color: TextColor::White,
            sticker: Sticker::None,
        }
    }
}

impl EditOptions {
    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }
    pub fn has_effects(&self) -> bool {
        self.has_text() || self.sticker != Sticker::None
    }
    pub fn needs_reencode(&self) -> bool {
        self.speed != Speed::Normal || self.has_effects()
    }
}

/// Decision for how a trim range is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrimPlan {
    /// Copy the packets between keyframe and end into a new MP4.
    Remux {
        start_us: i64,
        end_us: i64,
        keyframe_us: i64,
    },
    /// Re-encode with the hardware encoder.
    Reencode { reason: &'static str },
}

/// Chooses stream copy (remux) only when no effect/speed needs a re-encode and
/// the trim start lies on (or within tolerance of) a video keyframe.
pub fn plan_trim(
    in_secs: f64,
    out_secs: f64,
    duration_secs: f64,
    keyframes_secs: &[f64],
    needs_reencode: bool,
) -> TrimPlan {
    let dur_us = (duration_secs.max(0.0) * 1_000_000.0).round() as i64;
    let mut start_us = (in_secs.max(0.0) * 1_000_000.0).round() as i64;
    let mut end_us = (out_secs.max(0.0) * 1_000_000.0).round() as i64;
    start_us = start_us.clamp(0, dur_us.max(0));
    end_us = end_us.clamp(0, dur_us.max(0));
    if end_us <= start_us {
        return TrimPlan::Reencode {
            reason: "empty trim range",
        };
    }
    if needs_reencode {
        return TrimPlan::Reencode {
            reason: "speed or text/sticker needs a re-encode",
        };
    }
    let mut best: Option<i64> = None;
    for k in keyframes_secs {
        let k_us = (*k * 1_000_000.0).round() as i64;
        if (k_us - start_us).abs() <= KEYFRAME_TOLERANCE_US {
            if let Some(old) = best {
                if (k_us - start_us).abs() < (old - start_us).abs() {
                    best = Some(k_us);
                }
            } else {
                best = Some(k_us);
            }
        }
    }
    match best {
        Some(kf) => TrimPlan::Remux {
            start_us: kf,
            end_us,
            keyframe_us: kf,
        },
        None => TrimPlan::Reencode {
            reason: "trim start is not on a keyframe",
        },
    }
}

/// Free file name in the clip naming scheme with the `_trim` suffix.
pub fn unique_trim_path(save_dir: &Path, now: SystemTime) -> PathBuf {
    let stamp = file_timestamp(now);
    let mut candidate = save_dir.join(format!("saintclip_{stamp}{TRIM_SUFFIX}.mp4"));
    let mut n = 2;
    while candidate.exists() {
        candidate = save_dir.join(format!("saintclip_{stamp}{TRIM_SUFFIX}_{n}.mp4"));
        n += 1;
    }
    candidate
}

/// Index range `[start, end)` of video samples for a remux.
pub fn trim_indices(
    pts_us: &[i64],
    keyframes: &[bool],
    start_us: i64,
    end_us: i64,
) -> Option<(usize, usize)> {
    let mut start = None;
    for (i, (&p, &k)) in pts_us.iter().zip(keyframes.iter()).enumerate() {
        if k && (p - start_us).abs() <= KEYFRAME_TOLERANCE_US {
            start = Some(i);
            break;
        }
    }
    let start = start?;
    let mut end = start;
    for (i, &p) in pts_us.iter().enumerate().skip(start) {
        if p < end_us {
            end = i + 1;
        } else {
            break;
        }
    }
    if end > start {
        Some((start, end))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Minimal MP4 demuxer (H.264 + AAC, our muxer layout and standard MP4)
// ---------------------------------------------------------------------------

struct Track {
    handler: [u8; 4],
    timescale: u32,
    durations: Vec<u32>,
    sizes: Vec<u32>,
    offsets: Vec<u64>,
    keys: Vec<bool>,
    width: u32,
    height: u32,
    sps: Vec<u8>,
    pps: Vec<u8>,
    asc: Vec<u8>,
    channels: u16,
    sample_rate: u32,
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn child_boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= data.len() {
        let mut size = be32(&data[i..]) as usize;
        let typ = [data[i + 4], data[i + 5], data[i + 6], data[i + 7]];
        let mut header = 8usize;
        if size == 1 {
            if i + 16 > data.len() {
                break;
            }
            size = be64(&data[i + 8..]) as usize;
            header = 16;
        } else if size == 0 {
            size = data.len() - i;
        }
        if size < header || i + size > data.len() {
            break;
        }
        out.push((typ, &data[i + header..i + size]));
        i += size;
    }
    out
}

fn find_child<'a>(data: &'a [u8], typ: &[u8; 4]) -> Option<&'a [u8]> {
    child_boxes(data)
        .into_iter()
        .find(|(t, _)| t == typ)
        .map(|(_, p)| p)
}

fn full_box(data: &[u8]) -> Option<(u8, u32, &[u8])> {
    if data.len() < 4 {
        return None;
    }
    let version = data[0];
    let flags = ((data[1] as u32) << 16) | ((data[2] as u32) << 8) | data[3] as u32;
    Some((version, flags, &data[4..]))
}

#[derive(Debug, Clone)]
pub struct ClipMeta {
    pub duration_secs: f64,
    pub keyframes_secs: Vec<f64>,
}

fn parse_track(trak: &[u8]) -> Option<Track> {
    let mdia = find_child(trak, b"mdia")?;
    let mdhd = full_box(find_child(mdia, b"mdhd")?)?;
    let (version, _, rest) = mdhd;
    let timescale = if version == 1 {
        if rest.len() < 20 {
            return None;
        }
        be32(&rest[16..20])
    } else {
        if rest.len() < 12 {
            return None;
        }
        be32(&rest[8..12])
    };
    let timescale = timescale.max(1);
    let hdlr = full_box(find_child(mdia, b"hdlr")?)?;
    if hdlr.2.len() < 8 {
        return None;
    }
    let handler = [hdlr.2[4], hdlr.2[5], hdlr.2[6], hdlr.2[7]];
    let stbl = find_child(find_child(mdia, b"minf")?, b"stbl")?;

    // Sample sizes.
    let stsz = full_box(find_child(stbl, b"stsz")?)?;
    if stsz.2.len() < 8 {
        return None;
    }
    let fixed = be32(&stsz.2[0..4]);
    let count = be32(&stsz.2[4..8]) as usize;
    if count > 8_000_000 {
        return None;
    }
    let sizes: Vec<u32> = if fixed != 0 {
        vec![fixed; count]
    } else {
        if stsz.2.len() < 8 + count * 4 {
            return None;
        }
        (0..count)
            .map(|i| be32(&stsz.2[8 + i * 4..]))
            .collect()
    };

    // Chunk offsets.
    let chunk_offsets: Vec<u64> = if let Some(stco) = find_child(stbl, b"stco") {
        let fb = full_box(stco)?;
        let n = be32(&fb.2[0..4]) as usize;
        if fb.2.len() < 4 + n * 4 {
            return None;
        }
        (0..n).map(|i| be32(&fb.2[4 + i * 4..]) as u64).collect()
    } else if let Some(co64) = find_child(stbl, b"co64") {
        let fb = full_box(co64)?;
        let n = be32(&fb.2[0..4]) as usize;
        if fb.2.len() < 4 + n * 8 {
            return None;
        }
        (0..n).map(|i| be64(&fb.2[4 + i * 8..])).collect()
    } else {
        return None;
    };

    // Sample-to-chunk -> absolute offsets.
    let stsc = full_box(find_child(stbl, b"stsc")?)?;
    let n_entries = be32(&stsc.2[0..4]) as usize;
    if stsc.2.len() < 4 + n_entries * 12 {
        return None;
    }
    let entries: Vec<(u32, u32)> = (0..n_entries)
        .map(|i| {
            let p = 4 + i * 12;
            (be32(&stsc.2[p..p + 4]), be32(&stsc.2[p + 4..p + 8]))
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    let mut offsets = Vec::with_capacity(count);
    let mut sample_idx = 0usize;
    for (ci, &chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_no = (ci + 1) as u32;
        let mut spc = entries[0].1;
        for &(first, n) in &entries {
            if first <= chunk_no {
                spc = n;
            } else {
                break;
            }
        }
        let mut off = chunk_off;
        for _ in 0..spc {
            if sample_idx >= count {
                break;
            }
            offsets.push(off);
            off += sizes[sample_idx] as u64;
            sample_idx += 1;
        }
    }
    if offsets.len() != count {
        return None;
    }

    // Durations from stts.
    let stts = full_box(find_child(stbl, b"stts")?)?;
    let n_stts = be32(&stts.2[0..4]) as usize;
    if stts.2.len() < 4 + n_stts * 8 {
        return None;
    }
    let mut durations = Vec::with_capacity(count);
    for i in 0..n_stts {
        let p = 4 + i * 8;
        let c = be32(&stts.2[p..p + 4]);
        let d = be32(&stts.2[p + 4..p + 8]);
        for _ in 0..c {
            if durations.len() >= count {
                break;
            }
            durations.push(d);
        }
    }
    if durations.len() < count {
        durations.resize(count, *durations.last().unwrap_or(&1));
    }

    // Keyframes from stss.
    let mut keys = vec![true; count];
    if let Some(stss) = find_child(stbl, b"stss") {
        let fb = full_box(stss)?;
        let n = be32(&fb.2[0..4]) as usize;
        if fb.2.len() < 4 + n * 4 {
            return None;
        }
        keys = vec![false; count];
        for i in 0..n {
            let num = be32(&fb.2[4 + i * 4..]) as usize;
            if num >= 1 && num <= count {
                keys[num - 1] = true;
            }
        }
    }

    // Codec config from stsd.
    let stsd = full_box(find_child(stbl, b"stsd")?)?;
    let entry_count = be32(&stsd.2[0..4]) as usize;
    if entry_count == 0 {
        return None;
    }
    let entries_data = &stsd.2[4..];
    let (etype, epayload) = child_boxes(entries_data).into_iter().next()?;
    let mut track = Track {
        handler,
        timescale,
        durations,
        sizes,
        offsets,
        keys,
        width: 0,
        height: 0,
        sps: Vec::new(),
        pps: Vec::new(),
        asc: Vec::new(),
        channels: 0,
        sample_rate: 0,
    };
    if &etype == b"avc1" && epayload.len() >= 78 {
        track.width = be16(&epayload[24..26]) as u32;
        track.height = be16(&epayload[26..28]) as u32;
        if let Some(avcc) = find_child(&epayload[78..], b"avcC") {
            if avcc.len() > 6 {
                let mut i = 5usize;
                let n_sps = (avcc[i] & 0x1f) as usize;
                i += 1;
                if i + n_sps * 2 <= avcc.len() {
                    if let Ok(p) = parse_avcc_sps(avcc, &mut i, n_sps) {
                        track.sps = p;
                    }
                }
                if i < avcc.len() {
                    let n_pps = avcc[i] as usize;
                    i += 1;
                    if let Ok(p) = parse_avcc_sps(avcc, &mut i, n_pps) {
                        track.pps = p;
                    }
                }
            }
        }
    } else if &etype == b"mp4a" && epayload.len() >= 28 {
        track.channels = be16(&epayload[16..18]);
        track.sample_rate = be32(&epayload[24..28]) >> 16;
        if let Some(esds) = find_child(&epayload[28..], b"esds") {
            track.asc = parse_esds_asc(esds).unwrap_or_default();
        }
    }
    Some(track)
}

fn parse_avcc_sps(data: &[u8], i: &mut usize, n: usize) -> Result<Vec<u8>> {
    // Only the first parameter set is needed here.
    let mut first = Vec::new();
    for k in 0..n {
        ensure!(*i + 2 <= data.len(), "avcc truncated");
        let len = be16(&data[*i..*i + 2]) as usize;
        *i += 2;
        ensure!(*i + len <= data.len(), "avcc truncated");
        if k == 0 {
            first = data[*i..*i + len].to_vec();
        }
        *i += len;
    }
    Ok(first)
}

fn parse_esds_asc(esds: &[u8]) -> Option<Vec<u8>> {
    let fb = full_box(esds)?;
    let p = fb.2;
    let mut i = 0usize;
    while i + 2 <= p.len() {
        if p[i] == 0x05 {
            let mut j = i + 1;
            let mut len = 0usize;
            let mut b = *p.get(j)?;
            j += 1;
            len = (len << 7) | (b as usize & 0x7f);
            while b & 0x80 != 0 {
                b = *p.get(j)?;
                j += 1;
                len = (len << 7) | (b as usize & 0x7f);
            }
            if len > 0 && j + len <= p.len() {
                return Some(p[j..j + len].to_vec());
            }
        }
        i += 1;
    }
    None
}

fn parse_tracks(bytes: &[u8]) -> Result<Vec<Track>> {
    let moov = child_boxes(bytes)
        .into_iter()
        .find(|(t, _)| t == b"moov")
        .map(|(_, p)| p)
        .ok_or_else(|| anyhow!("no moov box"))?;
    let mut tracks = Vec::new();
    for (typ, payload) in child_boxes(moov) {
        if &typ == b"trak" {
            if let Some(t) = parse_track(payload) {
                tracks.push(t);
            }
        }
    }
    if tracks.is_empty() {
        bail!("no usable track");
    }
    Ok(tracks)
}

fn track_pts_us(track: &Track) -> Vec<i64> {
    let mut out = Vec::with_capacity(track.durations.len());
    let mut t: u64 = 0;
    for &d in &track.durations {
        out.push(((t as u128 * 1_000_000) / track.timescale as u128) as i64);
        t += d as u64;
    }
    out
}

/// Reads duration and keyframe times (seconds) for the editor timeline.
/// Returns `None` when the file is not a readable H.264/AAC MP4.
pub fn read_clip_meta(path: &Path) -> Option<ClipMeta> {
    let bytes = fs::read(path).ok()?;
    let tracks = parse_tracks(&bytes).ok()?;
    let video = tracks.iter().find(|t| &t.handler == b"vide")?;
    let pts = track_pts_us(video);
    let mut total_us = 0i64;
    for &p in pts.iter() {
        total_us = total_us.max(p);
    }
    if let Some(&last_d) = video.durations.last() {
        let last_pts = pts.last().copied().unwrap_or(0);
        total_us = total_us.max(
            last_pts + ((last_d as u128 * 1_000_000) / video.timescale as u128) as i64,
        );
    }
    let keyframes_secs = video
        .keys
        .iter()
        .zip(pts.iter())
        .filter(|(k, _)| **k)
        .map(|(_, p)| *p as f64 / 1_000_000.0)
        .collect();
    Some(ClipMeta {
        duration_secs: total_us as f64 / 1_000_000.0,
        keyframes_secs,
    })
}

/// Stream copy: writes only the selected packets into a new MP4 (no re-encode).
pub fn remux_trim(bytes: &[u8], start_us: i64, end_us: i64) -> Result<Vec<u8>> {
    let tracks = parse_tracks(bytes)?;
    let video = tracks
        .iter()
        .find(|t| &t.handler == b"vide")
        .ok_or_else(|| anyhow!("no video track"))?;
    ensure!(
        video.sps.len() >= 4 && video.pps.len() >= 2 && video.width >= 2 && video.height >= 2,
        "H.264 parameter sets missing"
    );
    let v_pts = track_pts_us(video);
    let (vs, ve) = trim_indices(&v_pts, &video.keys, start_us, end_us)
        .ok_or_else(|| anyhow!("trim start is not on a keyframe"))?;
    ensure!(
        video.keys.get(vs).copied().unwrap_or(false),
        "first video packet is not a keyframe"
    );
    let avg_d: f64 = video
        .durations
        .iter()
        .map(|&d| d as f64)
        .sum::<f64>()
        / video.durations.len().max(1) as f64;
    let fps = (video.timescale as f64 / avg_d.max(1.0)).round().clamp(1.0, 240.0) as u32;
    let default_dur_100ns = (10_000_000 / fps.max(1) as i64).max(1);

    let mut v_samples = Vec::with_capacity(ve - vs);
    let base_pts = v_pts[vs];
    for i in vs..ve {
        let off = video.offsets[i] as usize;
        let size = video.sizes[i] as usize;
        ensure!(off + size <= bytes.len(), "sample outside file");
        let pts = (v_pts[i] - base_pts).max(0);
        let dur = if i + 1 < ve {
            (v_pts[i + 1] - v_pts[i]).max(1)
        } else {
            default_dur_100ns
        };
        v_samples.push(crate::buffer::EncodedSample {
            pts,
            duration: dur,
            data: bytes[off..off + size].to_vec(),
            keyframe: video.keys[i],
            audio_system_peak: 0.0,
            audio_mic_peak: 0.0,
            black: false,
        });
    }
    ensure!(
        v_samples.first().is_some_and(|s| s.keyframe),
        "no keyframe at the trim start"
    );

    // Audio: AAC-LC 48 kHz mono or stereo (otherwise the caller re-encodes).
    let mut a_input: Option<Mp4AudioInput> = None;
    if let Some(audio) = tracks.iter().find(|t| &t.handler == b"soun") {
        let layout = if audio.sample_rate == 48_000
            && audio.channels == 2
            && (audio.asc == AAC_LC_48K_STEREO_ASC || audio.asc.is_empty())
        {
            Some((2u16, AAC_LC_48K_STEREO_ASC.to_vec()))
        } else if audio.sample_rate == 48_000
            && audio.channels == 1
            && (audio.asc == AAC_LC_48K_MONO_ASC || audio.asc.is_empty())
        {
            Some((1u16, AAC_LC_48K_MONO_ASC.to_vec()))
        } else {
            None
        };
        if let Some((channels, asc)) = layout {
            let a_pts = track_pts_us(audio);
            let frame_us = (AAC_SAMPLES_PER_FRAME as i64 * 1_000_000) / 48_000;
            let mut a_samples = Vec::new();
            for (i, &p) in a_pts.iter().enumerate() {
                if p + frame_us <= start_us || p >= end_us {
                    continue;
                }
                let off = audio.offsets[i] as usize;
                let size = audio.sizes[i] as usize;
                ensure!(off + size <= bytes.len(), "audio sample outside file");
                let pts = (p - base_pts).max(0);
                a_samples.push(crate::buffer::EncodedSample {
                    pts,
                    duration: frame_us,
                    data: bytes[off..off + size].to_vec(),
                    keyframe: true,
                    audio_system_peak: 0.0,
                    audio_mic_peak: 0.0,
                    black: false,
                });
            }
            if !a_samples.is_empty() {
                a_input = Some(Mp4AudioInput {
                    sample_rate: 48_000,
                    channels,
                    asc,
                    bitrate_bps: 192_000,
                    samples: a_samples,
                });
            }
        }
    }

    let video_input = Mp4VideoInput {
        width: video.width,
        height: video.height,
        fps,
        sps: video.sps.clone(),
        pps: video.pps.clone(),
        samples: v_samples,
    };
    build_mp4(&video_input, a_input.as_ref())
}

// ---------------------------------------------------------------------------
// Text / sticker rendering and NV12 conversion (burned into re-encoded video)
// ---------------------------------------------------------------------------

/// 5x7 pixel font: each row is a 5-bit mask (MSB left).
fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        '*' => [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        _ => [0x00; 7],
    }
}

fn color_bgra(c: TextColor) -> [u8; 4] {
    match c {
        TextColor::White => [255, 255, 255, 255],
        TextColor::Black => [0, 0, 0, 255],
    }
}
fn contrast_bgra(c: TextColor) -> [u8; 4] {
    match c {
        TextColor::White => [0, 0, 0, 255],
        TextColor::Black => [255, 255, 255, 255],
    }
}

fn put_pixel(img: &mut [u8], w: usize, h: usize, x: i32, y: i32, c: [u8; 4]) {
    if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
        return;
    }
    let i = (y as usize * w + x as usize) * 4;
    if i + 3 < img.len() {
        img[i..i + 4].copy_from_slice(&c);
    }
}

fn fill_rect(img: &mut [u8], w: usize, h: usize, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 4]) {
    for y in y0.max(0)..y1.min(h as i32) {
        for x in x0.max(0)..x1.min(w as i32) {
            put_pixel(img, w, h, x, y, c);
        }
    }
}

fn point_in_poly(px: f64, py: f64, poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if ((yi > py) != (yj > py))
            && px < (xj - xi) * (py - yi) / (yj - yi + 1e-12) + xi
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Draws the configured text and sticker into a BGRA frame (in place).
pub fn render_overlay(img: &mut [u8], w: usize, h: usize, opts: &EditOptions) {
    let fg = color_bgra(opts.color);
    let bg = contrast_bgra(opts.color);
    let cx0 = (opts.pos.0.clamp(0.0, 1.0) * w as f32).round() as i32;
    let cy0 = (opts.pos.1.clamp(0.0, 1.0) * h as f32).round() as i32;
    let text = opts.text.trim().to_ascii_uppercase();
    let has_text = !text.is_empty();
    let cell = (((h as f32 / 180.0) * opts.size.factor()).round() as i32).max(1);
    let mut text_cy = cy0;
    if opts.sticker != Sticker::None {
        let sy = if has_text { cy0 - (7 * cell * 2) } else { cy0 };
        let r = ((h as f32) * 0.07).round().max(6.0) as i32;
        draw_sticker(img, w, h, opts.sticker, cx0, sy, r, fg, bg);
        text_cy = sy + r + 3 * cell;
    }
    if !has_text {
        return;
    }
    let chars: Vec<char> = text.chars().collect();
    let total_w = (chars.len() as i32) * 6 * cell - cell;
    let total_h = 7 * cell;
    let x0 = cx0 - total_w / 2;
    let y0 = text_cy - total_h / 2;
    // Outline (one pixel outside the glyph mask) for contrast on any video.
    let outline = (cell / 3).max(2);
    for (ci, ch) in chars.iter().enumerate() {
        let g = glyph(*ch);
        let gx = x0 + ci as i32 * 6 * cell;
        for (row, bits) in g.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) == 0 {
                    continue;
                }
                let px = gx + col as i32 * cell;
                let py = y0 + row as i32 * cell;
                fill_rect(
                    img,
                    w,
                    h,
                    px - outline,
                    py - outline,
                    px + cell + outline,
                    py + cell + outline,
                    bg,
                );
            }
        }
    }
    for (ci, ch) in chars.iter().enumerate() {
        let g = glyph(*ch);
        let gx = x0 + ci as i32 * 6 * cell;
        for (row, bits) in g.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) == 0 {
                    continue;
                }
                let px = gx + col as i32 * cell;
                let py = y0 + row as i32 * cell;
                fill_rect(img, w, h, px, py, px + cell, py + cell, fg);
            }
        }
    }
}

fn draw_sticker(
    img: &mut [u8],
    w: usize,
    h: usize,
    sticker: Sticker,
    cx: i32,
    cy: i32,
    r: i32,
    fg: [u8; 4],
    bg: [u8; 4],
) {
    let thickness = (r / 4).max(2);
    match sticker {
        Sticker::None => {}
        Sticker::Circle => {
            for y in -r - thickness..=r + thickness {
                for x in -r - thickness..=r + thickness {
                    let d2 = (x * x + y * y) as f64;
                    let outer = (r + thickness) as f64;
                    let inner = (r - thickness).max(1) as f64;
                    if d2 <= outer * outer && d2 >= inner * inner {
                        put_pixel(img, w, h, cx + x, cy + y, fg);
                    }
                }
            }
        }
        Sticker::Square => {
            for y in -r - thickness..=r + thickness {
                for x in -r - thickness..=r + thickness {
                    let inner = (r - thickness).max(1);
                    let outer = r + thickness;
                    let in_outer = x.abs() <= outer && y.abs() <= outer;
                    let in_inner = x.abs() < inner && y.abs() < inner;
                    if in_outer && !in_inner {
                        put_pixel(img, w, h, cx + x, cy + y, fg);
                    }
                }
            }
        }
        Sticker::Cross => {
            for y in -r..=r {
                for x in -r..=r {
                    if x.abs() <= thickness || y.abs() <= thickness {
                        put_pixel(img, w, h, cx + x, cy + y, fg);
                    }
                }
            }
        }
        Sticker::Star => {
            let mut poly = Vec::new();
            for k in 0..10 {
                let ang = -std::f64::consts::FRAC_PI_2 + k as f64 * std::f64::consts::PI / 5.0;
                let rad = if k % 2 == 0 { r as f64 } else { r as f64 * 0.45 };
                poly.push((rad * ang.cos(), rad * ang.sin()));
            }
            for y in -r - thickness..=r + thickness {
                for x in -r - thickness..=r + thickness {
                    let (px, py) = (x as f64, y as f64);
                    let inside = point_in_poly(px, py, &poly);
                    let near = !inside && near_poly_edge(px, py, &poly, thickness as f64);
                    if inside || near {
                        put_pixel(img, w, h, cx + x, cy + y, if inside { fg } else { bg });
                    }
                }
            }
        }
    }
}

fn near_poly_edge(px: f64, py: f64, poly: &[(f64, f64)], dist: f64) -> bool {
    let n = poly.len();
    for i in 0..n {
        let (x1, y1) = poly[i];
        let (x2, y2) = poly[(i + 1) % n];
        let dx = x2 - x1;
        let dy = y2 - y1;
        let len2 = dx * dx + dy * dy;
        if len2 < 1e-9 {
            continue;
        }
        let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
        let qx = x1 + t * dx;
        let qy = y1 + t * dy;
        if (px - qx).powi(2) + (py - qy).powi(2) <= dist * dist {
            return true;
        }
    }
    false
}

/// BGRA (upper first, tight) -> NV12 (tight, BT.709 limited range).
pub fn bgra_to_nv12(bgra: &[u8], w: usize, h: usize, out: &mut Vec<u8>) {
    let y_size = w * h;
    out.clear();
    // NV12 chroma plane size = (w/2)*(h/2)*2 bytes.
    let uv_off = y_size;
    out.resize(y_size + (w / 2) * (h / 2) * 2, 0);
    let clamp8 = |v: i32| v.clamp(0, 255) as u8;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let b = bgra[i] as i32;
            let g = bgra[i + 1] as i32;
            let r = bgra[i + 2] as i32;
            let yy = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            out[y * w + x] = clamp8(yy);
        }
    }
    let h2 = h / 2;
    let w2 = w / 2;
    for y in 0..h2 {
        for x in 0..w2 {
            let mut r_sum = 0i32;
            let mut g_sum = 0i32;
            let mut b_sum = 0i32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let i = ((y * 2 + dy) * w + (x * 2 + dx)) * 4;
                    b_sum += bgra[i] as i32;
                    g_sum += bgra[i + 1] as i32;
                    r_sum += bgra[i + 2] as i32;
                }
            }
            let r = r_sum / 4;
            let g = g_sum / 4;
            let b = b_sum / 4;
            let u = ((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
            let uv = uv_off + y * w2 * 2 + x * 2;
            out[uv] = clamp8(u);
            out[uv + 1] = clamp8(v);
        }
    }
}

/// Simple audio stretch in PCM16 stereo 48 kHz (linear interpolation).
/// `speed < 1.0` makes the audio longer and lower (slow motion).
pub fn stretch_pcm(pcm: &[u8], speed: f64) -> Vec<u8> {
    let frames = pcm.len() / 4;
    if frames == 0 || speed <= 0.0 {
        return Vec::new();
    }
    let out_frames = ((frames as f64) / speed).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_frames * 4);
    for i in 0..out_frames {
        let src = i as f64 * speed;
        let i0 = (src.floor() as usize).min(frames - 1);
        let i1 = (i0 + 1).min(frames - 1);
        let frac = src - src.floor();
        for ch in 0..2 {
            let a = i16::from_le_bytes([pcm[i0 * 4 + ch * 2], pcm[i0 * 4 + ch * 2 + 1]]) as f64;
            let b = i16::from_le_bytes([pcm[i1 * 4 + ch * 2], pcm[i1 * 4 + ch * 2 + 1]]) as f64;
            let v = (a + (b - a) * frac).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Save worker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SaveRequest {
    pub source: PathBuf,
    pub save_dir: PathBuf,
    pub in_secs: f64,
    pub out_secs: f64,
    pub duration_secs: f64,
    pub options: EditOptions,
    pub bitrate_bps: u32,
    pub audio_bitrate_bps: u32,
    pub encoder: String,
}

#[derive(Debug, Clone)]
pub struct SaveDone {
    pub path: PathBuf,
    /// "remux" or "reencode:<label>".
    pub method: String,
}

fn write_atomic(save_dir: &Path, bytes: &[u8], now: SystemTime) -> Result<PathBuf> {
    fs::create_dir_all(save_dir)
        .with_context(|| format!("cannot create folder {}", save_dir.display()))?;
    let final_path = unique_trim_path(save_dir, now);
    let part_path = final_path.with_extension("mp4.part");
    {
        let mut f = fs::File::create(&part_path)
            .with_context(|| format!("cannot create file {}", part_path.display()))?;
        f.write_all(bytes)?;
        f.flush()?;
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e).with_context(|| format!("renaming to {} failed", final_path.display()));
    }
    Ok(final_path)
}

/// Saves the edited clip as a new file. Called on a background worker thread;
/// the original file is never changed.
pub fn save_edit(req: &SaveRequest) -> Result<SaveDone> {
    let now = SystemTime::now();
    let bytes = fs::read(&req.source)
        .with_context(|| format!("cannot read {}", req.source.display()))?;
    let meta = read_clip_meta(&req.source).ok_or_else(|| anyhow!("clip metadata not readable"))?;
    let plan = plan_trim(
        req.in_secs,
        req.out_secs,
        req.duration_secs.max(meta.duration_secs),
        &meta.keyframes_secs,
        req.options.needs_reencode(),
    );
    match plan {
        TrimPlan::Remux {
            start_us, end_us, ..
        } => {
            match remux_trim(&bytes, start_us, end_us) {
                Ok(out) => {
                    let path = write_atomic(&req.save_dir, &out, now)?;
                    let method = "remux".to_string();
                    crate::log::info(&format!(
                        "Editor: saved '{}' (trim stream copy/remux, no re-encode, {:.2}-{:.2} s).",
                        path.file_name().and_then(|n| n.to_str()).unwrap_or("clip"),
                        req.in_secs,
                        req.out_secs
                    ));
                    return Ok(SaveDone { path, method });
                }
                Err(e) => {
                    crate::log::warn(&format!(
                        "Editor: remux not possible ({e:#}); re-encoding with the hardware encoder."
                    ));
                }
            }
        }
        TrimPlan::Reencode { reason } => {
            crate::log::info(&format!("Editor: re-encode needed: {reason}."));
        }
    }
    let (out, label) = reencode(&req, &bytes)?;
    let path = write_atomic(&req.save_dir, &out, now)?;
    let method = format!("reencode:{label}");
    crate::log::info(&format!(
        "Editor: saved '{}' (re-encoded with {}, speed {}, text {}, sticker {}).",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("clip"),
        label,
        req.options.speed.label(),
        if req.options.has_text() { "yes" } else { "no" },
        req.options.sticker.label()
    ));
    Ok(SaveDone { path, method })
}

#[cfg(windows)]
mod encode_worker {
    use super::*;
    use crate::buffer::EncodedSample;
    use crate::encoder::{
        open_best_encoder, AacEncoder, RawVideoFrame, VideoParams, VideoSample,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample, MFShutdown, MFStartup,
        MFSTARTUP_FULL, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    fn make_nv12_sample(data: &[u8]) -> Result<VideoSample> {
        unsafe {
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            if ptr.is_null() {
                let _ = buffer.Unlock();
                bail!("NV12 buffer lock failed");
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            let _ = buffer.Unlock();
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample: IMFSample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            Ok(VideoSample(sample))
        }
    }

    pub(super) fn reencode(req: &SaveRequest, source_bytes: &[u8]) -> Result<(Vec<u8>, String)> {
        let _ = source_bytes;
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                    CoUninitialize();
                }
            }
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)
                .map_err(|e| anyhow!("Media Foundation could not be started: {e}"))?;
        }
        let _guard = Guard;

        let decoded = crate::player::decode_video_all(&req.source)?;
        let src_w = decoded.width as usize;
        let src_h = decoded.height as usize;
        ensure!(src_w >= 2 && src_h >= 2 && !decoded.frames.is_empty(), "no video frames");
        let w = src_w & !1;
        let h = src_h & !1;
        let t0 = decoded.frames[0].0;
        let in_us = (req.in_secs.max(0.0) * 1_000_000.0) as i64;
        let out_us = (req.out_secs.max(0.0) * 1_000_000.0) as i64;
        // Selected frames (relative timestamps), cropped to even size.
        let mut selected: Vec<(i64, Vec<u8>)> = Vec::new();
        for (ts, bgra) in &decoded.frames {
            let rel = ts - t0;
            if rel < in_us || rel >= out_us {
                continue;
            }
            let mut frame = if src_w == w && src_h == h {
                bgra.clone()
            } else {
                let mut f = vec![0u8; w * h * 4];
                for y in 0..h {
                    let s = y * src_w * 4;
                    f[y * w * 4..y * w * 4 + w * 4]
                        .copy_from_slice(&bgra[s..s + w * 4]);
                }
                f
            };
            if req.options.has_effects() {
                render_overlay(&mut frame, w, h, &req.options);
            }
            selected.push((rel, frame));
        }
        ensure!(!selected.is_empty(), "trim range contains no video frames");

        // Source frame rate from timestamps.
        let fps = if selected.len() >= 2 {
            let mut deltas = Vec::new();
            for pair in selected.windows(2).take(60) {
                let d = pair[1].0 - pair[0].0;
                if d > 0 {
                    deltas.push(d);
                }
            }
            deltas.sort_unstable();
            if let Some(&med) = deltas.get(deltas.len() / 2) {
                (10_000_000.0 / med as f64).round().clamp(15.0, 120.0) as u32
            } else {
                30
            }
        } else {
            30
        };
        let speed = req.options.speed.multiplier();
        let frame_dur = (10_000_000 / fps.max(1) as i64).max(1);
        let first = selected[0].0;
        let last = selected.last().map(|f| f.0).unwrap_or(first) + frame_dur;
        let span = ((last - first).max(1) as f64 / 10_000_000.0) * speed;
        let out_count = ((span * fps as f64).ceil() as usize).max(1).min(1_000_000);

        let params = VideoParams {
            width: w as u32,
            height: h as u32,
            fps,
            bitrate_bps: req.bitrate_bps.max(1_000_000),
            gop_frames: (fps * 2).max(1),
            encoder: if req.encoder.trim().is_empty() {
                "auto".to_string()
            } else {
                req.encoder.clone()
            },
        };
        let mut enc = open_best_encoder(&params)?;
        let mut config = enc.take_config();
        let mut encoded: Vec<EncodedSample> = Vec::new();
        let mut raw_out = Vec::new();
        let mut nv12: Vec<u8> = Vec::new();
        let mut last_src_idx = 0usize;
        for j in 0..out_count {
            let rel_out = j as f64 * speed / fps as f64 * 10_000_000.0;
            let target_ts = first + rel_out.round() as i64;
            // Advance to the last source frame whose timestamp is <= target.
            while last_src_idx + 1 < selected.len() && selected[last_src_idx + 1].0 <= target_ts {
                last_src_idx += 1;
            }
            bgra_to_nv12(&selected[last_src_idx].1, w, h, &mut nv12);
            let sample = make_nv12_sample(&nv12)?;
            let frame = RawVideoFrame {
                pts: j as i64 * frame_dur,
                duration: frame_dur,
                sample,
                black: false,
            };
            raw_out.clear();
            enc.encode_frame(frame, &mut raw_out)?;
            if let Some(cfg) = enc.take_config() {
                config = Some(cfg);
            }
            for pkt in raw_out.drain(..) {
                if let Some(sps) = &pkt.avcc.sps {
                    if let Some(pps) = &pkt.avcc.pps {
                        config = Some(crate::encoder::AvcConfig {
                            sps: sps.clone(),
                            pps: pps.clone(),
                        });
                    }
                }
                if !pkt.avcc.data.is_empty() {
                    encoded.push(EncodedSample {
                        pts: pkt.pts,
                        duration: pkt.duration,
                        data: pkt.avcc.data,
                        keyframe: pkt.avcc.keyframe,
                        audio_system_peak: 0.0,
                        audio_mic_peak: 0.0,
                        black: false,
                    });
                }
            }
        }
        enc.finish_encoding(&mut raw_out)?;
        if let Some(cfg) = enc.take_config() {
            config = Some(cfg);
        }
        for pkt in raw_out.drain(..) {
            if let Some(sps) = &pkt.avcc.sps {
                if let Some(pps) = &pkt.avcc.pps {
                    config = Some(crate::encoder::AvcConfig {
                        sps: sps.clone(),
                        pps: pps.clone(),
                    });
                }
            }
            if !pkt.avcc.data.is_empty() {
                encoded.push(EncodedSample {
                    pts: pkt.pts,
                    duration: pkt.duration,
                    data: pkt.avcc.data,
                    keyframe: pkt.avcc.keyframe,
                    audio_system_peak: 0.0,
                    audio_mic_peak: 0.0,
                    black: false,
                });
            }
        }
        ensure!(!encoded.is_empty(), "encoder returned no video packets");
        // Rebase timestamps to 0.
        let base = encoded[0].pts;
        for s in encoded.iter_mut() {
            s.pts -= base;
        }
        ensure!(encoded[0].keyframe, "encoder did not start with a keyframe");
        let cfg = config.ok_or_else(|| anyhow!("encoder did not report SPS/PPS"))?;
        let label = format!(
            "{} ({})",
            enc.label(),
            if enc.is_hardware() { "hardware" } else { "software" }
        );

        // Audio: decode once, cut to the trim range, stretch, encode to AAC.
        let mut audio_input: Option<Mp4AudioInput> = None;
        if let Some(pcm) = unsafe { crate::player::audio::load_audio(&req.source) } {
            let channels = pcm.channels.max(1) as usize;
            let rate = pcm.sample_rate.max(1) as usize;
            let mut stereo: Vec<u8> = Vec::new();
            if channels == 2 {
                stereo = pcm.bytes;
            } else {
                let frames = pcm.bytes.len() / 2;
                stereo.reserve(frames * 4);
                for i in 0..frames {
                    let s = &pcm.bytes[i * 2..i * 2 + 2];
                    stereo.extend_from_slice(s);
                    stereo.extend_from_slice(s);
                }
            }
            let total_frames = stereo.len() / 4;
            let start_f = ((req.in_secs.max(0.0) * rate as f64) as usize).min(total_frames);
            let end_f = ((req.out_secs.max(0.0) * rate as f64) as usize).min(total_frames);
            if end_f > start_f && rate == 48_000 {
                let cut = &stereo[start_f * 4..end_f * 4];
                let stretched = stretch_pcm(cut, speed);
                if !stretched.is_empty() {
                    // Pad to full AAC frames.
                    let frame_bytes = 1024 * 4;
                    let mut padded = stretched;
                    let rem = padded.len() % frame_bytes;
                    if rem != 0 {
                        padded.resize(padded.len() + (frame_bytes - rem), 0);
                    }
                    let mut aac = AacEncoder::open(req.audio_bitrate_bps.max(64_000), 2)?;
                    let mut a_samples: Vec<EncodedSample> = Vec::new();
                    let mut pts = 0i64;
                    for block in padded.chunks_exact(frame_bytes) {
                        for (p, data) in aac.encode(pts, block)? {
                            a_samples.push(EncodedSample {
                                pts: p - base,
                                duration: 213_333,
                                data,
                                keyframe: true,
                                audio_system_peak: 0.0,
                                audio_mic_peak: 0.0,
                                black: false,
                            });
                        }
                        pts += 213_333;
                    }
                    if !a_samples.is_empty() {
                        audio_input = Some(Mp4AudioInput {
                            sample_rate: 48_000,
                            channels: 2,
                            asc: AAC_LC_48K_STEREO_ASC.to_vec(),
                            bitrate_bps: req.audio_bitrate_bps.max(64_000),
                            samples: a_samples,
                        });
                    }
                }
            }
        }

        let video_input = Mp4VideoInput {
            width: w as u32,
            height: h as u32,
            fps,
            sps: cfg.sps,
            pps: cfg.pps,
            samples: encoded,
        };
        let out = build_mp4(&video_input, audio_input.as_ref())?;
        Ok((out, label))
    }
}

#[cfg(windows)]
fn reencode(req: &SaveRequest, source_bytes: &[u8]) -> Result<(Vec<u8>, String)> {
    encode_worker::reencode(req, source_bytes)
}

#[cfg(not(windows))]
fn reencode(_req: &SaveRequest, _source_bytes: &[u8]) -> Result<(Vec<u8>, String)> {
    bail!("re-encoding is available on Windows only")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::EncodedSample;

    #[test]
    fn trim_plan_remux_when_on_keyframe() {
        let k = [0.0, 2.0, 4.0, 6.0];
        assert_eq!(
            plan_trim(2.0, 5.0, 8.0, &k, false),
            TrimPlan::Remux {
                start_us: 2_000_000,
                end_us: 5_000_000,
                keyframe_us: 2_000_000
            }
        );
        // Small tolerance around a keyframe still remuxes.
        assert!(matches!(
            plan_trim(2.02, 5.0, 8.0, &k, false),
            TrimPlan::Remux { .. }
        ));
    }

    #[test]
    fn trim_plan_reencodes_when_needed() {
        let k = [0.0, 2.0, 4.0];
        assert!(matches!(
            plan_trim(2.0, 5.0, 8.0, &k, true),
            TrimPlan::Reencode { .. }
        ));
        assert!(matches!(
            plan_trim(1.2, 5.0, 8.0, &k, false),
            TrimPlan::Reencode { .. }
        ));
        assert!(matches!(
            plan_trim(4.0, 4.0, 8.0, &k, false),
            TrimPlan::Reencode { .. }
        ));
    }

    #[test]
    fn trim_indices_selects_packets() {
        let pts = [0, 1_000_000, 2_000_000, 3_000_000, 4_000_000];
        let keys = [true, false, true, false, true];
        assert_eq!(trim_indices(&pts, &keys, 2_000_000, 3_500_000), Some((2, 4)));
        assert_eq!(trim_indices(&pts, &keys, 1_000_000, 3_500_000), None);
        assert_eq!(trim_indices(&pts, &keys, 0, 5_000_000), Some((0, 5)));
    }

    #[test]
    fn trim_names_have_suffix_and_unique() {
        let dir = std::env::temp_dir().join(format!("saintclip_editor_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_763_000_000);
        let p1 = unique_trim_path(&dir, now);
        assert!(p1.to_string_lossy().ends_with("_trim.mp4"));
        fs::write(&p1, b"x").unwrap();
        let p2 = unique_trim_path(&dir, now);
        assert_ne!(p1, p2);
        assert!(p2.to_string_lossy().ends_with("_trim_2.mp4"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn options_reencode_choice() {
        let mut o = EditOptions::default();
        assert!(!o.needs_reencode());
        o.text = "hello".into();
        assert!(o.needs_reencode());
        o.text.clear();
        o.speed = Speed::Half;
        assert!(o.needs_reencode());
        o.speed = Speed::Normal;
        o.sticker = Sticker::Star;
        assert!(o.needs_reencode());
    }

    #[test]
    fn roundtrip_build_meta_and_remux() {
        let mk = |pts: i64, data: Vec<u8>, key: bool| EncodedSample {
            pts,
            duration: 333_333,
            data,
            keyframe: key,
            audio_system_peak: 0.0,
            audio_mic_peak: 0.0,
            black: false,
        };
        let video: Vec<EncodedSample> = (0..8)
            .map(|i| {
                mk(
                    i * 333_333,
                    vec![0, 0, 0, 2, if i == 0 || i == 4 { 0x65 } else { 0x41 }, i as u8],
                    i == 0 || i == 4,
                )
            })
            .collect();
        let audio: Vec<EncodedSample> = (0..16)
            .map(|i| mk(i * 213_333, vec![0x21, i as u8, 0x10], true))
            .collect();
        let bytes = build_mp4(
            &Mp4VideoInput {
                width: 320,
                height: 180,
                fps: 30,
                sps: vec![0x67, 0x42, 0x00, 0x1E],
                pps: vec![0x68, 0xCE, 0x3C, 0x80],
                samples: video,
            },
            Some(&Mp4AudioInput {
                sample_rate: 48_000,
                channels: 2,
                asc: AAC_LC_48K_STEREO_ASC.to_vec(),
                bitrate_bps: 160_000,
                samples: audio,
            }),
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("saintclip_meta_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("clip.mp4");
        fs::write(&p, &bytes).unwrap();
        let meta = read_clip_meta(&p).unwrap();
        assert!(!meta.keyframes_secs.is_empty());
        assert!(meta.keyframes_secs.len() >= 2);
        assert!((meta.keyframes_secs[1] - 4.0 * 333_333.0 / 1e7).abs() < 0.01);
        let _ = fs::remove_dir_all(&dir);
        // Remux from the second keyframe to the end.
        let kf = meta.keyframes_secs[1];
        let plan = plan_trim(kf + 0.02, 0.25, 0.3, &meta.keyframes_secs, false);
        match plan {
            TrimPlan::Remux {
                start_us, end_us, ..
            } => {
                let out = remux_trim(&bytes, start_us, end_us).unwrap();
                assert_eq!(&out[4..8], b"ftyp");
            }
            other => panic!("expected remux, got {other:?}"),
        }
    }

    #[test]
    fn overlay_changes_pixels_and_nv12_size() {
        let mut img = vec![10u8; 64 * 36 * 4];
        let opts = EditOptions {
            text: "Hi".into(),
            sticker: Sticker::Star,
            ..EditOptions::default()
        };
        render_overlay(&mut img, 64, 36, &opts);
        assert!(img.iter().any(|&v| v == 255));
        let mut nv12 = Vec::new();
        bgra_to_nv12(&img, 64, 36, &mut nv12);
        assert_eq!(nv12.len(), 64 * 36 * 3 / 2);
        // Black BGRA converts to limited-range black (Y=16, U=V=128).
        let black = vec![0u8; 4 * 4 * 4];
        bgra_to_nv12(&black, 4, 4, &mut nv12);
        assert_eq!(nv12[0], 16);
        assert_eq!(nv12[16], 128);
    }

    #[test]
    fn pcm_stretch_speeds() {
        let pcm: Vec<u8> = (0..100i16)
            .flat_map(|v| {
                let mut b = Vec::new();
                b.extend_from_slice(&(v * 100).to_le_bytes());
                b.extend_from_slice(&(v * 100).to_le_bytes());
                b
            })
            .collect();
        assert_eq!(stretch_pcm(&pcm, 1.0).len(), pcm.len());
        assert_eq!(stretch_pcm(&pcm, 0.5).len(), pcm.len() * 2);
        assert_eq!(stretch_pcm(&pcm, 0.25).len(), pcm.len() * 4);
    }
}
