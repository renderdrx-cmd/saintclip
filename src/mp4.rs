//! Minimal MP4 muxer (ISO BMFF) for H.264 + AAC.
//!
//! Data is only assembled, never re-encoded. The muxer intentionally has no
//! Windows dependencies so it can be tested separately.
//!
//! Structure: ftyp + mdat + moov. Each sample is its own chunk
//! (stsc: 1 sample per chunk), the chunk offsets point into the mdat.

use crate::buffer::EncodedSample;
use anyhow::{ensure, Result};

pub const VIDEO_TIMESCALE: u32 = 90_000;
pub const AUDIO_TIMESCALE: u32 = 48_000;
pub const AAC_SAMPLES_PER_FRAME: u32 = 1024;
/// AudioSpecificConfig for AAC-LC, 48 kHz, stereo: 00010 0011 0010 000.
pub const AAC_LC_48K_STEREO_ASC: [u8; 2] = [0x11, 0x90];
/// AudioSpecificConfig for AAC-LC, 48 kHz, mono: 00010 0011 0001 000.
pub const AAC_LC_48K_MONO_ASC: [u8; 2] = [0x11, 0x88];

/// Result of an Annex B/AVCC normalization of a video packet.
#[derive(Debug, Clone, Default)]
pub struct AvccPacket {
    /// Length-prefixed NAL units (4-byte big-endian length), without SPS/PPS.
    pub data: Vec<u8>,
    /// Contains an IDR slice (NAL type 5).
    pub keyframe: bool,
    /// Found SPS (if present in the packet).
    pub sps: Option<Vec<u8>>,
    /// Found PPS (if present in the packet).
    pub pps: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Mp4VideoInput {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    /// AVCC packets (length prefixes), first packet must be a keyframe.
    pub samples: Vec<EncodedSample>,
}

/// Borrowed view of the video track. Saves a full copy of all encoded video
/// bytes (90 s long recording: hundreds of MB) when an MP4 is built.
pub struct Mp4VideoRef<'a> {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sps: &'a [u8],
    pub pps: &'a [u8],
    pub samples: &'a [EncodedSample],
}

#[derive(Debug, Clone)]
pub struct Mp4AudioInput {
    pub sample_rate: u32,
    pub channels: u16,
    pub asc: Vec<u8>,
    pub bitrate_bps: u32,
    /// Raw AAC frames (without ADTS header), 1024 samples each.
    pub samples: Vec<EncodedSample>,
}

// ---------------------------------------------------------------------------
// NAL / Annex B
// ---------------------------------------------------------------------------

fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

/// Splits an H.264 byte stream into NAL units.
/// Detects Annex B (start codes) and already length-prefixed data (AVCC).
pub fn split_nals(data: &[u8]) -> Result<Vec<&[u8]>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if let Some((first_pos, _)) = find_start_code(data, 0) {
        let mut nals = Vec::new();
        let mut cur = first_pos;
        loop {
            let Some((pos, sc_len)) = find_start_code(data, cur) else {
                break;
            };
            let start = pos + sc_len;
            let end = match find_start_code(data, start) {
                Some((next_pos, _)) => next_pos,
                None => data.len(),
            };
            if end > start {
                nals.push(&data[start..end]);
            }
            cur = start;
        }
        return Ok(nals);
    }

    // No start code: interpret as 4-byte length prefixes.
    let mut nals = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        ensure!(len > 0, "AVCC NAL with length 0");
        ensure!(pos + len <= data.len(), "AVCC NAL length outside the data");
        nals.push(&data[pos..pos + len]);
        pos += len;
    }
    ensure!(pos == data.len(), "incomplete AVCC header");
    Ok(nals)
}

/// Converts an encoded video packet to AVCC, removes SPS/PPS from the
/// payload and reports keyframes as well as found parameter sets.
pub fn annexb_to_avcc(data: &[u8]) -> Result<AvccPacket> {
    let nals = split_nals(data)?;
    let mut out = AvccPacket::default();
    // Exact payload size up front: the AVCC data is kept in the ring buffers
    // for the full clip length, so spare capacity from Vec growth would cost
    // memory for every stored packet.
    let mut payload_len = 0usize;
    for nal in &nals {
        if !nal.is_empty() && matches!(nal[0] & 0x1F, 1..=6) {
            payload_len += 4 + nal.len();
        }
    }
    out.data = Vec::with_capacity(payload_len);
    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        let nal_type = nal[0] & 0x1F;
        match nal_type {
            7 => {
                if out.sps.is_none() {
                    out.sps = Some(nal.to_vec());
                }
            }
            8 => {
                if out.pps.is_none() {
                    out.pps = Some(nal.to_vec());
                }
            }
            1..=6 => {
                if nal_type == 5 {
                    out.keyframe = true;
                }
                out.data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                out.data.extend_from_slice(nal);
            }
            _ => {
                // Do not write AUD, filler, end-of-sequence etc. into MP4 samples.
            }
        }
    }
    Ok(out)
}

/// Reads SPS and PPS from a sequence header blob (Annex B or AVCC).
pub fn parse_parameter_sets(blob: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let mut sps = None;
    let mut pps = None;
    if let Ok(nals) = split_nals(blob) {
        for nal in nals {
            if nal.is_empty() {
                continue;
            }
            match nal[0] & 0x1F {
                7 if sps.is_none() => sps = Some(nal.to_vec()),
                8 if pps.is_none() => pps = Some(nal.to_vec()),
                _ => {}
            }
        }
    }
    (sps, pps)
}

// ---------------------------------------------------------------------------
// Box helpers
// ---------------------------------------------------------------------------

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}
fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn make_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = 8u32.saturating_add(payload.len() as u32);
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&be32(size));
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    out
}

fn make_full_box(tag: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(version);
    body.extend_from_slice(&flags.to_be_bytes()[1..4]);
    body.extend_from_slice(payload);
    make_box(tag, &body)
}

fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.len()).sum());
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

const MATRIX: [u32; 9] = [
    0x0001_0000, 0, 0, // independent
    0, 0x0001_0000, 0, // independent
    0, 0, 0x4000_0000, // 1.0 in 2.30
];

// ---------------------------------------------------------------------------
// Sample Tables
// ---------------------------------------------------------------------------

fn build_stts(durations: &[u32]) -> Vec<u8> {
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for d in durations {
        if let Some(last) = entries.last_mut() {
            if last.1 == *d {
                last.0 += 1;
                continue;
            }
        }
        entries.push((1, *d));
    }
    let mut p = Vec::with_capacity(4 + entries.len() * 8);
    p.extend_from_slice(&be32(entries.len() as u32));
    for (count, delta) in entries {
        p.extend_from_slice(&be32(count));
        p.extend_from_slice(&be32(delta));
    }
    make_full_box(b"stts", 0, 0, &p)
}

fn build_stss(keyframes: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + keyframes.len() * 4);
    p.extend_from_slice(&be32(keyframes.len() as u32));
    for n in keyframes {
        p.extend_from_slice(&be32(*n));
    }
    make_full_box(b"stss", 0, 0, &p)
}

fn build_stsc() -> Vec<u8> {
    // 1 sample per chunk, one entry is enough for all chunks.
    let mut p = Vec::with_capacity(16);
    p.extend_from_slice(&be32(1));
    p.extend_from_slice(&be32(1)); // first_chunk
    p.extend_from_slice(&be32(1)); // samples_per_chunk
    p.extend_from_slice(&be32(1)); // sample_description_index
    make_full_box(b"stsc", 0, 0, &p)
}

fn build_stsz(sizes: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + sizes.len() * 4);
    p.extend_from_slice(&be32(0)); // fixed sample size not used
    p.extend_from_slice(&be32(sizes.len() as u32));
    for s in sizes {
        p.extend_from_slice(&be32(*s));
    }
    make_full_box(b"stsz", 0, 0, &p)
}

fn build_stco(offsets: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + offsets.len() * 4);
    p.extend_from_slice(&be32(offsets.len() as u32));
    for o in offsets {
        p.extend_from_slice(&be32(*o));
    }
    make_full_box(b"stco", 0, 0, &p)
}

fn build_dinf() -> Vec<u8> {
    // dref with one "url " entry, flags=1 (self-contained).
    let url = make_full_box(b"url ", 0, 1, &[]);
    let mut dref_payload = Vec::with_capacity(4 + url.len());
    dref_payload.extend_from_slice(&be32(1));
    dref_payload.extend_from_slice(&url);
    let dref = make_full_box(b"dref", 0, 0, &dref_payload);
    make_box(b"dinf", &dref)
}

fn build_stbl(children: &[Vec<u8>]) -> Vec<u8> {
    make_box(b"stbl", &concat(children))
}

fn build_minf(vmhd: Vec<u8>, stbl: Vec<u8>) -> Vec<u8> {
    let dinf = build_dinf();
    let mut body = Vec::new();
    body.extend_from_slice(&vmhd);
    body.extend_from_slice(&dinf);
    body.extend_from_slice(&stbl);
    make_box(b"minf", &body)
}

fn build_mdhd(timescale: u32, duration: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(20);
    p.extend_from_slice(&be32(0)); // creation_time
    p.extend_from_slice(&be32(0)); // modification_time
    p.extend_from_slice(&be32(timescale));
    p.extend_from_slice(&be32(duration));
    p.extend_from_slice(&be16(0x55C4)); // language "und"
    p.extend_from_slice(&be16(0)); // pre_defined
    make_full_box(b"mdhd", 0, 0, &p)
}

fn build_hdlr(handler: &[u8; 4], name: &str) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&be32(0)); // pre_defined
    p.extend_from_slice(handler);
    p.extend_from_slice(&[0u8; 12]); // reserved
    p.extend_from_slice(name.as_bytes());
    p.push(0);
    make_full_box(b"hdlr", 0, 0, &p)
}

fn build_tkhd(track_id: u32, duration_ms: u32, is_audio: bool, width: u16, height: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(80);
    p.extend_from_slice(&be32(0)); // creation
    p.extend_from_slice(&be32(0)); // modification
    p.extend_from_slice(&be32(track_id));
    p.extend_from_slice(&be32(0)); // reserved
    p.extend_from_slice(&be32(duration_ms));
    p.extend_from_slice(&[0u8; 8]); // reserved
    p.extend_from_slice(&be16(0)); // layer
    p.extend_from_slice(&be16(0)); // alternate_group
    p.extend_from_slice(&be16(if is_audio { 0x0100 } else { 0 })); // volume
    p.extend_from_slice(&be16(0)); // reserved
    for m in MATRIX {
        p.extend_from_slice(&be32(m));
    }
    p.extend_from_slice(&be32((width as u32) << 16));
    p.extend_from_slice(&be32((height as u32) << 16));
    make_full_box(b"tkhd", 0, 0x0000_0003, &p)
}

fn build_mvhd(duration_ms: u32, next_track_id: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(96);
    p.extend_from_slice(&be32(0)); // creation
    p.extend_from_slice(&be32(0)); // modification
    p.extend_from_slice(&be32(1000)); // timescale
    p.extend_from_slice(&be32(duration_ms));
    p.extend_from_slice(&be32(0x0001_0000)); // rate 1.0
    p.extend_from_slice(&be16(0x0100)); // volume 1.0
    p.extend_from_slice(&[0u8; 10]); // reserved
    for m in MATRIX {
        p.extend_from_slice(&be32(m));
    }
    p.extend_from_slice(&[0u8; 24]); // pre_defined
    p.extend_from_slice(&be32(next_track_id));
    make_full_box(b"mvhd", 0, 0, &p)
}

fn build_avcc(sps: &[u8], pps: &[u8]) -> Result<Vec<u8>> {
    ensure!(sps.len() >= 4, "SPS too short");
    ensure!(pps.len() >= 1, "PPS missing");
    ensure!(sps.len() <= u16::MAX as usize && pps.len() <= u16::MAX as usize, "SPS/PPS too large");
    let mut p = Vec::new();
    p.push(1); // configurationVersion
    p.extend_from_slice(&sps[1..4]); // AVCProfileIndication, profile_compatibility, AVCLevelIndication
    p.push(0xFF); // reserved(6) | lengthSizeMinusOne(2) = 3
    p.push(0xE1); // reserved(3) | numOfSequenceParameterSets(5) = 1
    p.extend_from_slice(&be16(sps.len() as u16));
    p.extend_from_slice(sps);
    p.push(1); // numOfPictureParameterSets
    p.extend_from_slice(&be16(pps.len() as u16));
    p.extend_from_slice(pps);
    // High profile extension for avcC (chroma_format_idc etc.).
    if matches!(sps[1], 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        p.extend_from_slice(&[0xFD, 0xF8, 0xF8, 0x00]); // 4:2:0, 8 bit, no SPS ext
    }
    Ok(p)
}

fn build_avc1(video: &Mp4VideoRef<'_>) -> Result<Vec<u8>> {
    let avcc = build_avcc(video.sps, video.pps)?;
    let mut p = Vec::with_capacity(78 + avcc.len());
    p.extend_from_slice(&[0u8; 6]); // reserved
    p.extend_from_slice(&be16(1)); // data_reference_index
    p.extend_from_slice(&be16(0)); // pre_defined
    p.extend_from_slice(&be16(0)); // reserved
    p.extend_from_slice(&[0u8; 12]); // pre_defined[3]
    p.extend_from_slice(&be16(video.width as u16));
    p.extend_from_slice(&be16(video.height as u16));
    p.extend_from_slice(&be32(0x0048_0000)); // horizresolution 72 dpi
    p.extend_from_slice(&be32(0x0048_0000)); // vertresolution
    p.extend_from_slice(&be32(0)); // reserved
    p.extend_from_slice(&be16(1)); // frame_count
    p.extend_from_slice(&[0u8; 32]); // compressorname
    p.extend_from_slice(&be16(0x0018)); // depth
    p.extend_from_slice(&be16(0xFFFF)); // pre_defined = -1
    let mut entry = Vec::new();
    entry.extend_from_slice(&p);
    entry.extend_from_slice(&make_box(b"avcC", &avcc));
    Ok(make_box(b"avc1", &entry))
}

fn build_esds(audio: &Mp4AudioInput) -> Vec<u8> {
    let asc = &audio.asc;
    // DecoderSpecificInfo
    let mut dsi = Vec::new();
    dsi.push(0x05);
    dsi.push(asc.len() as u8);
    dsi.extend_from_slice(asc);

    // DecoderConfigDescriptor
    let mut dcd = Vec::new();
    dcd.push(0x40); // objectTypeIndication: MPEG-4 Audio
    dcd.push(0x15); // streamType (Audio) << 2 | upStream(0) | reserved(1)
    dcd.extend_from_slice(&[0, 0, 0]); // bufferSizeDB
    dcd.extend_from_slice(&be32(audio.bitrate_bps.max(1))); // maxBitrate
    dcd.extend_from_slice(&be32(audio.bitrate_bps.max(1))); // avgBitrate

    // SLConfigDescriptor (predefined)
    let sl = [0x06u8, 0x01, 0x02];

    let mut es_content = Vec::new();
    es_content.extend_from_slice(&be16(0)); // ES_ID
    es_content.push(0x00); // flags
    es_content.push(0x04);
    es_content.push((dcd.len() + dsi.len()) as u8);
    es_content.extend_from_slice(&dcd);
    es_content.extend_from_slice(&dsi);
    es_content.extend_from_slice(&sl);

    let mut p = Vec::new();
    p.push(0x03); // ES_Descriptor
    p.push(es_content.len() as u8);
    p.extend_from_slice(&es_content);
    make_full_box(b"esds", 0, 0, &p)
}

fn build_mp4a(audio: &Mp4AudioInput) -> Vec<u8> {
    let mut p = Vec::with_capacity(28);
    p.extend_from_slice(&[0u8; 6]); // reserved
    p.extend_from_slice(&be16(1)); // data_reference_index
    p.extend_from_slice(&[0u8; 8]); // version, revision, vendor
    p.extend_from_slice(&be16(audio.channels));
    p.extend_from_slice(&be16(16)); // sample size
    p.extend_from_slice(&be16(0)); // pre_defined
    p.extend_from_slice(&be16(0)); // reserved
    p.extend_from_slice(&be32(audio.sample_rate << 16)); // 16.16 fix
    let mut entry = Vec::new();
    entry.extend_from_slice(&p);
    entry.extend_from_slice(&build_esds(audio));
    make_box(b"mp4a", &entry)
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Sample durations in the 90 kHz video timescale on a stable nominal frame
/// grid. QPC timestamps can place two frames closer than one frame; writing
/// those raw deltas makes a demuxer with a fixed output time base see two
/// frames on the same tick ("non monotonically increasing dts"). Every sample
/// therefore gets at least one nominal frame, dropped frames keep their full
/// gap, and the total duration matches the real elapsed time.
fn video_durations_90k(samples: &[EncodedSample], fps: u32) -> Vec<u32> {
    let n = samples.len();
    let default_vdur = ((VIDEO_TIMESCALE as f64) / (fps.max(1) as f64)).round().max(1.0) as u32;
    if n == 0 {
        return Vec::new();
    }
    let fps = fps.max(1) as i64;
    let base = samples[0].pts;
    let mut slots = Vec::with_capacity(n);
    let mut prev: i64 = -1;
    for s in samples {
        let rel = s.pts.saturating_sub(base);
        let mut idx = if rel > 0 {
            ((rel as i128 * fps as i128 + 5_000_000) / 10_000_000) as i64
        } else {
            0
        };
        if idx <= prev {
            idx = prev.saturating_add(1);
        }
        prev = idx;
        slots.push(idx.max(0) as u64);
    }
    let tick = |idx: u64| -> u64 {
        ((idx as u128 * VIDEO_TIMESCALE as u128) / fps as u128) as u64
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let d = if i + 1 < n {
            tick(slots[i + 1]).saturating_sub(tick(slots[i])).max(1)
        } else {
            default_vdur as u64
        };
        out.push(d.min(u32::MAX as u64) as u32);
    }
    out
}

/// Builds a complete MP4 file in memory with one optional audio track.
#[cfg(test)]
pub fn build_mp4(video: &Mp4VideoInput, audio: Option<&Mp4AudioInput>) -> Result<Vec<u8>> {
    match audio {
        Some(a) => build_mp4_tracks(video, std::slice::from_ref(a)),
        None => build_mp4_tracks(video, &[]),
    }
}

/// Builds a complete MP4 file in memory with zero, one or more audio tracks
/// (for example game sound and microphone as two separate AAC tracks).
pub fn build_mp4_tracks(video: &Mp4VideoInput, audios: &[Mp4AudioInput]) -> Result<Vec<u8>> {
    let v = Mp4VideoRef {
        width: video.width,
        height: video.height,
        fps: video.fps,
        sps: &video.sps,
        pps: &video.pps,
        samples: &video.samples,
    };
    build_mp4_tracks_ref(&v, audios)
}

/// Same as `build_mp4_tracks` with borrowed sample slices (no video copy).
pub fn build_mp4_tracks_ref(video: &Mp4VideoRef<'_>, audios: &[Mp4AudioInput]) -> Result<Vec<u8>> {
    ensure!(video.width >= 2 && video.height >= 2, "invalid video size");
    ensure!(video.fps >= 1, "invalid frame rate");
    ensure!(!video.samples.is_empty(), "no video samples");
    ensure!(video.samples[0].keyframe, "first video sample is not a keyframe");
    ensure!(!video.sps.is_empty() && !video.pps.is_empty(), "SPS/PPS missing");

    let audios: Vec<&Mp4AudioInput> = audios.iter().filter(|a| !a.samples.is_empty()).collect();

    let v_durs = video_durations_90k(video.samples, video.fps);
    let v_total_90k: u64 = v_durs.iter().map(|d| *d as u64).sum();

    struct AudioTrack<'a> {
        a: &'a Mp4AudioInput,
        rate: u32,
        frame_dur: u32,
        count: usize,
        total: u64,
    }
    let tracks: Vec<AudioTrack> = audios
        .iter()
        .map(|a| {
            let rate = a.sample_rate.max(1);
            let frame_dur = ((AAC_SAMPLES_PER_FRAME as u64 * rate as u64) / AUDIO_TIMESCALE as u64)
                .max(1) as u32;
            let count = a.samples.len();
            AudioTrack {
                a,
                rate,
                frame_dur,
                count,
                total: count as u64 * frame_dur as u64,
            }
        })
        .collect();

    // ftyp
    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(b"isom");
    ftyp_payload.extend_from_slice(&be32(0x0000_0200));
    ftyp_payload.extend_from_slice(b"isom");
    ftyp_payload.extend_from_slice(b"iso2");
    ftyp_payload.extend_from_slice(b"avc1");
    ftyp_payload.extend_from_slice(b"mp41");
    let ftyp = make_box(b"ftyp", &ftyp_payload);

    let mut out = Vec::with_capacity(ftyp.len() + 8 + 1024 * 1024);
    out.extend_from_slice(&ftyp);
    let mdat_start = out.len();
    out.extend_from_slice(&[0u8; 8]); // placeholder mdat header

    // Interleaving: mix video track (90 kHz) and all audio tracks (sample
    // rate) by normalized time.
    let mut v_offsets: Vec<u32> = Vec::with_capacity(video.samples.len());
    let mut a_offsets: Vec<Vec<u32>> = tracks.iter().map(|t| Vec::with_capacity(t.count)).collect();
    let mut a_sizes: Vec<Vec<u32>> = tracks.iter().map(|t| Vec::with_capacity(t.count)).collect();
    let mut v_sizes: Vec<u32> = Vec::with_capacity(video.samples.len());
    let mut vi = 0usize;
    let mut ai: Vec<usize> = vec![0; tracks.len()];
    let mut v_cum: u64 = 0;
    let mut a_cum: Vec<u64> = vec![0; tracks.len()];

    loop {
        // Pick the audio track with the earliest normalized timestamp that
        // still has samples left.
        let mut pick: Option<usize> = None;
        for i in 0..tracks.len() {
            if ai[i] >= tracks[i].count {
                continue;
            }
            let earlier = match pick {
                None => true,
                Some(b) => {
                    let left = (a_cum[i] as u128) * (tracks[b].rate as u128);
                    let right = (a_cum[b] as u128) * (tracks[i].rate as u128);
                    left < right || (left == right && i < b)
                }
            };
            if earlier {
                pick = Some(i);
            }
        }
        let take_video = if vi >= video.samples.len() {
            false
        } else if let Some(t) = pick {
            // v_cum/90000 <= a_cum/a_rate  <=>  v_cum * a_rate <= a_cum * 90000
            (v_cum as u128) * (tracks[t].rate as u128)
                <= (a_cum[t] as u128) * (VIDEO_TIMESCALE as u128)
        } else {
            true
        };

        if take_video {
            let s = &video.samples[vi];
            let offset = u32::try_from(out.len()).map_err(|_| anyhow::anyhow!("MP4 larger than 4 GB"))?;
            v_offsets.push(offset);
            v_sizes.push(u32::try_from(s.data.len()).unwrap_or(u32::MAX));
            out.extend_from_slice(&s.data);
            v_cum += v_durs[vi] as u64;
            vi += 1;
        } else if let Some(t) = pick {
            let s = &tracks[t].a.samples[ai[t]];
            let offset = u32::try_from(out.len()).map_err(|_| anyhow::anyhow!("MP4 larger than 4 GB"))?;
            a_offsets[t].push(offset);
            a_sizes[t].push(u32::try_from(s.data.len()).unwrap_or(u32::MAX));
            out.extend_from_slice(&s.data);
            a_cum[t] += tracks[t].frame_dur as u64;
            ai[t] += 1;
        }

        if vi >= video.samples.len() && ai.iter().zip(tracks.iter()).all(|(n, t)| *n >= t.count) {
            break;
        }
    }

    let mdat_size = out.len() - mdat_start;
    ensure!(mdat_size <= u32::MAX as usize, "mdat too large for 32-bit MP4");
    out[mdat_start..mdat_start + 4].copy_from_slice(&be32(mdat_size as u32));
    out[mdat_start + 4..mdat_start + 8].copy_from_slice(b"mdat");

    // Times for moov (movie timescale = 1000).
    let v_dur_ms = ((v_total_90k as u128 * 1000) / VIDEO_TIMESCALE as u128) as u32;
    let mut movie_dur_ms = v_dur_ms;

    // --- Video track ---
    let ftyp_plus_mdat_hdr = (mdat_start + 8) as u64;
    let _ = ftyp_plus_mdat_hdr; // Offsets are already absolute.

    let keyframes: Vec<u32> = video
        .samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.keyframe)
        .map(|(i, _)| (i + 1) as u32)
        .collect();

    let avc1 = build_avc1(video)?;
    let stsd_v = {
        let mut p = Vec::new();
        p.extend_from_slice(&be32(1));
        p.extend_from_slice(&avc1);
        make_full_box(b"stsd", 0, 0, &p)
    };
    let vmhd = make_full_box(b"vmhd", 0, 1, &[0u8; 8]);
    let stbl_v = build_stbl(&[
        stsd_v,
        build_stts(&v_durs),
        build_stss(&keyframes),
        build_stsc(),
        build_stsz(&v_sizes),
        build_stco(&v_offsets),
    ]);
    let minf_v = build_minf(vmhd, stbl_v);
    let mdia_v = make_box(
        b"mdia",
        &concat(&[
            build_mdhd(VIDEO_TIMESCALE, v_total_90k.min(u32::MAX as u64) as u32),
            build_hdlr(b"vide", "VideoHandler"),
            minf_v,
        ]),
    );
    let tkhd_v = build_tkhd(1, v_dur_ms, false, video.width as u16, video.height as u16);
    let trak_v = make_box(b"trak", &concat(&[tkhd_v, mdia_v]));

    let mut moov_children = Vec::new();
    moov_children.push(trak_v);

    // --- Audio tracks (optional, one or more) ---
    for (j, t) in tracks.iter().enumerate() {
        let a = t.a;
        let a_dur_ms = ((t.total as u128 * 1000) / t.rate as u128) as u32;
        movie_dur_ms = movie_dur_ms.max(a_dur_ms);
        let mp4a = build_mp4a(a);
        let stsd_a = {
            let mut p = Vec::new();
            p.extend_from_slice(&be32(1));
            p.extend_from_slice(&mp4a);
            make_full_box(b"stsd", 0, 0, &p)
        };
        let smhd = make_full_box(b"smhd", 0, 0, &[0u8; 4]);
        let a_sizes_all = vec![t.frame_dur; t.count];
        let stbl_a = build_stbl(&[
            stsd_a,
            build_stts(&a_sizes_all),
            build_stsc(),
            build_stsz(&a_sizes[j]),
            build_stco(&a_offsets[j]),
        ]);
        let minf_a = build_minf(smhd, stbl_a);
        let mdia_a = make_box(
            b"mdia",
            &concat(&[
                build_mdhd(t.rate, t.total.min(u32::MAX as u64) as u32),
                build_hdlr(b"soun", "SoundHandler"),
                minf_a,
            ]),
        );
        let tkhd_a = build_tkhd((j + 2) as u32, a_dur_ms, true, 0, 0);
        let trak_a = make_box(b"trak", &concat(&[tkhd_a, mdia_a]));
        moov_children.push(trak_a);
    }

    moov_children.insert(0, build_mvhd(movie_dur_ms, (2 + tracks.len()) as u32));
    let moov = make_box(b"moov", &concat(&moov_children));
    out.extend_from_slice(&moov);

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pts: i64, data: Vec<u8>, key: bool) -> EncodedSample {
        EncodedSample {
            pts,
            duration: 1,
            data,
            keyframe: key,
            audio_system_peak: 0.0,
            audio_mic_peak: 0.0,
            black: false,
        }
    }

    fn box_types(data: &[u8]) -> Vec<String> {
        fn walk(data: &[u8], out: &mut Vec<String>) {
            let mut i = 0;
            while i + 8 <= data.len() {
                let size = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
                let tag = String::from_utf8_lossy(&data[i + 4..i + 8]).to_string();
                if size < 8 || i + size > data.len() {
                    break;
                }
                out.push(tag.clone());
                if matches!(tag.as_str(), "moov" | "trak" | "mdia" | "minf" | "stbl" | "dinf") {
                    walk(&data[i + 8..i + size], out);
                } else if tag == "stsd" {
                    // FullBox (4) + entry_count (4), then sample entries.
                    walk(&data[i + 16..i + size], out);
                }
                i += size;
            }
        }
        let mut out = Vec::new();
        walk(data, &mut out);
        out
    }

    #[test]
    fn splitted_annexb_and_sps_pps() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F]); // SPS (High)
        pkt.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80]); // PPS
        pkt.extend_from_slice(&[0, 0, 1, 0x65, 0x88, 0x84, 0x21]); // IDR
        pkt.extend_from_slice(&[0, 0, 0, 1, 0x06, 0x05, 0x01]); // SEI
        let avcc = annexb_to_avcc(&pkt).unwrap();
        assert!(avcc.keyframe);
        assert_eq!(avcc.sps.unwrap(), vec![0x67, 0x64, 0x00, 0x1F]);
        assert_eq!(avcc.pps.unwrap(), vec![0x68, 0xEE, 0x3C, 0x80]);
        // IDR (4 bytes) + SEI (3 bytes), each with a 4-byte length field
        let mut expect = Vec::new();
        expect.extend_from_slice(&4u32.to_be_bytes());
        expect.extend_from_slice(&[0x65, 0x88, 0x84, 0x21]);
        expect.extend_from_slice(&3u32.to_be_bytes());
        expect.extend_from_slice(&[0x06, 0x05, 0x01]);
        assert_eq!(avcc.data, expect);
        // Second pass: already AVCC -> identical
        let again = annexb_to_avcc(&avcc.data).unwrap();
        assert_eq!(again.data, expect);
        assert!(again.keyframe);
    }

    #[test]
    fn avcc_and_sequence_header() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E]);
        blob.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80]);
        let (sps, pps) = parse_parameter_sets(&blob);
        assert_eq!(sps.unwrap(), vec![0x67, 0x42, 0x00, 0x1E]);
        assert_eq!(pps.unwrap(), vec![0x68, 0xCE, 0x3C, 0x80]);
        let avcc = build_avcc(&[0x67, 0x42, 0x00, 0x1E], &[0x68, 0xCE, 0x3C, 0x80]).unwrap();
        assert_eq!(avcc[0], 1);
        assert_eq!(&avcc[1..4], &[0x42, 0x00, 0x1E]);
        assert_eq!(avcc[4], 0xFF);
        assert_eq!(avcc[5], 0xE1);
        // Main profile: no high extension
        assert_eq!(avcc.len(), 6 + 2 + 4 + 1 + 2 + 4);
    }

    #[test]
    fn mp4_has_expected_boxes() {
        let video = Mp4VideoInput {
            width: 1280,
            height: 720,
            fps: 30,
            sps: vec![0x67, 0x42, 0x00, 0x1E],
            pps: vec![0x68, 0xCE, 0x3C, 0x80],
            samples: vec![
                sample(0, vec![0, 0, 0, 2, 0x65, 0x01], true),
                sample(333_333, vec![0, 0, 0, 2, 0x41, 0x02], false),
                sample(666_667, vec![0, 0, 0, 2, 0x41, 0x03], false),
            ],
        };
        let audio = Mp4AudioInput {
            sample_rate: 48_000,
            channels: 2,
            asc: AAC_LC_48K_STEREO_ASC.to_vec(),
            bitrate_bps: 192_000,
            samples: vec![sample(0, vec![0x21, 0x10, 0x04], false); 4],
        };
        let mp4 = build_mp4(&video, Some(&audio)).unwrap();
        assert_eq!(&mp4[4..8], b"ftyp");
        let types = box_types(&mp4);
        for want in [
            "moov", "mvhd", "trak", "tkhd", "mdia", "mdhd", "hdlr", "minf", "vmhd", "smhd", "stbl",
            "stsd", "avc1", "mp4a", "stts", "stss", "stsc", "stsz", "stco",
        ] {
            assert!(types.iter().any(|t| t == want), "Box {want} missing: {types:?}");
        }
        // avcC and esds are inside the sample entries.
        assert!(mp4.windows(4).any(|w| w == b"avcC"));
        assert!(mp4.windows(4).any(|w| w == b"esds"));
        // Exactly two traks
        assert_eq!(types.iter().filter(|t| *t == "trak").count(), 2);
        // mdat size matches
        let mdat_pos = mp4.windows(4).position(|w| w == b"mdat").unwrap() - 4;
        let mdat_size = u32::from_be_bytes(mp4[mdat_pos..mdat_pos + 4].try_into().unwrap()) as usize;
        assert!(mdat_pos + mdat_size <= mp4.len());
        // Payload: 3 video (6 each) + 4 audio (3 each) = 30 bytes
        assert_eq!(mdat_size, 8 + 3 * 6 + 4 * 3);
    }

    #[test]
    fn video_dts_strictly_increases_for_1202_frames_at_60_fps() {
        // Last-frame export with 1202 frames at 60 fps: every sample duration
        // must be positive and the DTS grid strictly monotonic.
        let fps = 60u32;
        let frame = 10_000_000i64 / fps as i64;
        let video: Vec<EncodedSample> = (0..1202i64)
            .map(|i| {
                let mut s = sample(
                    i * frame,
                    vec![0, 0, 0, 2, if i == 0 { 0x65 } else { 0x41 }, i as u8],
                    i == 0,
                );
                s.duration = frame;
                s
            })
            .collect();
        let out = build_mp4(
            &Mp4VideoInput {
                width: 320,
                height: 180,
                fps,
                sps: vec![0x67, 0x42, 0x00, 0x1E],
                pps: vec![0x68, 0xCE, 0x3C, 0x80],
                samples: video,
            },
            None,
        )
        .unwrap();
        // Parse stts of the video track and sum to 1202 positive durations.
        let stts_pos = out.windows(4).position(|w| w == b"stts").unwrap();
        let entries = u32::from_be_bytes([
            out[stts_pos + 8],
            out[stts_pos + 9],
            out[stts_pos + 10],
            out[stts_pos + 11],
        ]) as usize;
        let mut total = 0u64;
        let mut count = 0u64;
        for i in 0..entries {
            let p = stts_pos + 12 + i * 8;
            let n = u32::from_be_bytes([out[p], out[p + 1], out[p + 2], out[p + 3]]) as u64;
            let d = u32::from_be_bytes([out[p + 4], out[p + 5], out[p + 6], out[p + 7]]) as u64;
            assert!(d > 0, "zero sample duration");
            total += n * d;
            count += n;
        }
        assert_eq!(count, 1202);
        assert_eq!(total, 1202 * 1500);
    }

    #[test]
    fn jittered_short_deltas_get_a_full_frame_and_keep_long_gaps() {
        // Two frames 0.5 ms apart and one dropped frame (2x gap) at 30 fps.
        let fps = 30u32;
        let frame = 10_000_000i64 / fps as i64;
        let mut pts = 5_000_000_000i64;
        let mut video = Vec::new();
        for i in 0..10i64 {
            video.push(sample(
                pts,
                vec![0, 0, 0, 2, if i == 0 { 0x65 } else { 0x41 }, i as u8],
                i == 0,
            ));
            pts += if i == 3 { 0.5e6 as i64 } else if i == 6 { frame * 2 } else { frame };
        }
        let durs = video_durations_90k(&video, fps);
        assert_eq!(durs.len(), video.len());
        // Every sample is at least one nominal frame (3000 ticks at 90 kHz).
        assert!(durs.iter().all(|d| *d >= 3000), "short duration: {durs:?}");
        // The dropped frame kept two frames of time.
        assert!(durs.contains(&6000), "dropped frame gap lost: {durs:?}");
        let out = build_mp4(
            &Mp4VideoInput {
                width: 320,
                height: 180,
                fps,
                sps: vec![0x67, 0x42, 0x00, 0x1E],
                pps: vec![0x68, 0xCE, 0x3C, 0x80],
                samples: video,
            },
            None,
        )
        .unwrap();
        // All stts entries are positive and the total covers the frames.
        let stts_pos = out.windows(4).position(|w| w == b"stts").unwrap();
        let entries = u32::from_be_bytes([
            out[stts_pos + 8],
            out[stts_pos + 9],
            out[stts_pos + 10],
            out[stts_pos + 11],
        ]) as usize;
        let mut count = 0u64;
        for i in 0..entries {
            let p = stts_pos + 12 + i * 8;
            let n = u32::from_be_bytes([out[p], out[p + 1], out[p + 2], out[p + 3]]) as u64;
            let d = u32::from_be_bytes([out[p + 4], out[p + 5], out[p + 6], out[p + 7]]) as u64;
            assert!(d > 0, "zero sample duration");
            count += n;
        }
        assert_eq!(count, 10);
    }

    #[test]
    fn two_audio_tracks_have_own_tracks_and_timing() {
        let video = Mp4VideoInput {
            width: 640,
            height: 360,
            fps: 30,
            sps: vec![0x67, 0x42, 0x00, 0x1E],
            pps: vec![0x68, 0xCE, 0x3C, 0x80],
            samples: (0..3)
                .map(|i| {
                    sample(
                        i * 333_333,
                        vec![0, 0, 0, 2, if i == 0 { 0x65 } else { 0x41 }, i as u8],
                        i == 0,
                    )
                })
                .collect(),
        };
        let mk_audio = |tag: u8| Mp4AudioInput {
            sample_rate: 48_000,
            channels: 2,
            asc: AAC_LC_48K_STEREO_ASC.to_vec(),
            bitrate_bps: 160_000,
            samples: (0..4u8)
                .map(|i| sample(i as i64 * 213_333, vec![tag, i, 0x10], true))
                .collect(),
        };
        let game = mk_audio(0x21);
        let mic = mk_audio(0x31);
        let mp4 = build_mp4_tracks(&video, &[game, mic]).unwrap();
        let types = box_types(&mp4);
        assert_eq!(types.iter().filter(|t| *t == "trak").count(), 3);
        assert_eq!(types.iter().filter(|t| *t == "mp4a").count(), 2);
        // esds sits inside each mp4a sample entry.
        assert_eq!(mp4.windows(4).filter(|w| *w == b"esds").count(), 2);
        let mdat_pos = mp4.windows(4).position(|w| w == b"mdat").unwrap() - 4;
        let mdat_size = u32::from_be_bytes(mp4[mdat_pos..mdat_pos + 4].try_into().unwrap()) as usize;
        // 3 video samples (6 bytes) + 4 game + 4 microphone (3 bytes each).
        assert_eq!(mdat_size, 8 + 3 * 6 + 4 * 3 + 4 * 3);
        // Both audio tracks have the same duration (4 AAC frames).
        fn collect_mdhd(data: &[u8], out: &mut Vec<(u32, u32)>) {
            let mut i = 0usize;
            while i + 8 <= data.len() {
                let size = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
                if size < 8 || i + size > data.len() {
                    break;
                }
                let tag = &data[i + 4..i + 8];
                if tag == b"mdhd" && size >= 28 {
                    let timescale = u32::from_be_bytes(data[i + 20..i + 24].try_into().unwrap());
                    let dur = u32::from_be_bytes(data[i + 24..i + 28].try_into().unwrap());
                    out.push((timescale, dur));
                } else if matches!(tag, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl") {
                    collect_mdhd(&data[i + 8..i + size], out);
                }
                i += size;
            }
        }
        let mut mdhd = Vec::new();
        collect_mdhd(&mp4, &mut mdhd);
        let audio: Vec<(u32, u32)> = mdhd.into_iter().filter(|(ts, _)| *ts == 48_000).collect();
        assert_eq!(audio.len(), 2);
        assert!(audio.iter().all(|(_, dur)| *dur == 4 * 1024), "audio track duration");
    }

    #[test]
    fn video_only_mp4() {
        let video = Mp4VideoInput {
            width: 640,
            height: 360,
            fps: 30,
            sps: vec![0x67, 0x64, 0x00, 0x1F],
            pps: vec![0x68, 0xEE, 0x3C, 0x80],
            samples: vec![sample(1000, vec![0, 0, 0, 2, 0x65, 0x01], true)],
        };
        let mp4 = build_mp4(&video, None).unwrap();
        let types = box_types(&mp4);
        assert!(!types.iter().any(|t| t == "mp4a"));
        assert!(types.iter().any(|t| t == "stss"));
        assert!(mp4.windows(4).any(|w| w == b"avcC"));
        // High profile -> avcC with 4 ext bytes
        let pos = mp4.windows(4).position(|w| w == b"avcC").unwrap();
        let avcc_len = u32::from_be_bytes(mp4[pos - 4..pos].try_into().unwrap()) as usize;
        assert_eq!(avcc_len, 8 + 6 + 2 + 4 + 1 + 2 + 4 + 4);
    }

    #[test]
    fn first_sample_must_be_keyframe() {
        let video = Mp4VideoInput {
            width: 640,
            height: 360,
            fps: 30,
            sps: vec![0x67, 0x42, 0x00, 0x1E],
            pps: vec![0x68, 0xCE, 0x3C, 0x80],
            samples: vec![sample(0, vec![0, 0, 0, 2, 0x41, 0x01], false)],
        };
        assert!(build_mp4(&video, None).is_err());
    }
}
