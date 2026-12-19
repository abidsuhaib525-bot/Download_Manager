//! Own Matroska/WebM muxer: remuxes one video + optional audio WebM/MKV into a
//! single Matroska or WebM file. No ffmpeg; CodecPrivate and Opus delay preserved.

use std::io::{BufWriter, Write};
use std::path::Path;

use mydlm_media::webm::{WebmFile, WebmTrack, WebmTrackType};
use crate::{MuxError, MuxSummary};

const ID_EBML: u32 = 0x1A45DFA3;
const ID_SEGMENT: u32 = 0x18538067;
const ID_SEEKHEAD: u32 = 0x114D9B74;
const ID_INFO: u32 = 0x1549A966;
const ID_TRACKS: u32 = 0x1654AE6B;
const ID_CLUSTER: u32 = 0x1F43B675;
const ID_CUES: u32 = 0x1C53BB6B;

const OUT_SCALE_NS: u64 = 1_000_000;

fn id_bytes(id: u32) -> Vec<u8> {
    let bytes = id.to_be_bytes();
    let first_nz = bytes.iter().position(|b| *b != 0).unwrap_or(3);
    bytes[first_nz..].to_vec()
}

fn vint_size(n: u64, out: &mut Vec<u8>) {
    // Minimal-width EBML size encoding (1..8 bytes).
    let mut width = 1usize;
    while width < 8 && n >= ((1u64 << (7 * width)) - 1) {
        width += 1;
    }
    let marker = 1u64 << (7 * width);
    let value = marker | n;
    let bytes = value.to_be_bytes();
    out.extend_from_slice(&bytes[8 - width..]);
}

fn elem(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = id_bytes(id);
    vint_size(payload.len() as u64, &mut v);
    v.extend_from_slice(payload);
    v
}

fn uint_payload(v: u64) -> Vec<u8> {
    if v == 0 {
        return vec![0];
    }
    let bytes = v.to_be_bytes();
    let first_nz = bytes.iter().position(|b| *b != 0).unwrap_or(7);
    bytes[first_nz..].to_vec()
}

fn elem_uint(id: u32, v: u64) -> Vec<u8> {
    elem(id, &uint_payload(v))
}

fn elem_float(id: u32, v: f64) -> Vec<u8> {
    elem(id, &v.to_be_bytes())
}

fn elem_str(id: u32, s: &str) -> Vec<u8> {
    elem(id, s.as_bytes())
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(total);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn ebml_header(doc_type: &str) -> Vec<u8> {
    let body = cat(&[
        elem_uint(0x4286, 1),
        elem_uint(0x42F7, 1),
        elem_uint(0x42F2, 4),
        elem_uint(0x42F3, 8),
        elem_str(0x4282, doc_type),
        elem_uint(0x4287, 4),
        elem_uint(0x4285, 2),
    ]);
    elem(ID_EBML, &body)
}

struct OutTrack {
    src: WebmTrack,
    out_number: u64,
}

fn track_entry(t: &OutTrack) -> Vec<u8> {
    let mut parts = vec![
        elem_uint(0xD7, t.out_number),
        elem_uint(0x73C5, t.out_number),
        elem_uint(0x83, match t.src.kind {
            WebmTrackType::Video => 1,
            WebmTrackType::Audio => 2,
            WebmTrackType::Other => 3,
        }),
        elem_str(0x86, &t.src.codec_id),
    ];
    if !t.src.codec_private.is_empty() {
        parts.push(elem(0x63A2, &t.src.codec_private));
    }
    if !t.src.language.is_empty() {
        parts.push(elem_str(0x22B59C, &t.src.language));
    }
    if let Some(dd) = t.src.default_duration_ns {
        parts.push(elem_uint(0x23E383, dd));
    }
    if t.src.codec_delay_ns > 0 {
        parts.push(elem_uint(0x56AA, t.src.codec_delay_ns));
    }
    if t.src.seek_preroll_ns > 0 {
        parts.push(elem_uint(0x56BB, t.src.seek_preroll_ns));
    }
    match t.src.kind {
        WebmTrackType::Video => {
            let v = cat(&[
                elem_uint(0xB0, t.src.width as u64),
                elem_uint(0xBA, t.src.height as u64),
            ]);
            parts.push(elem(0xE0, &v));
        }
        WebmTrackType::Audio => {
            let a = cat(&[
                elem_float(0xB5, t.src.sampling_freq),
                elem_uint(0x9F, t.src.channels),
            ]);
            parts.push(elem(0xE1, &a));
        }
        WebmTrackType::Other => {}
    }
    elem(0xAE, &cat(&parts))
}

fn block_elem(out_number: u64, rel_ticks: i16, keyframe: bool, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 8);
    vint_size(out_number, &mut body);
    body.extend_from_slice(&rel_ticks.to_be_bytes());
    body.push(if keyframe { 0x80 } else { 0x00 });
    body.extend_from_slice(payload);
    elem(0xA3, &body)
}

struct PlannedBlock<'a> {
    out_track: usize,
    is_video: bool,
    ticks: i64,
    keyframe: bool,
    payload: &'a [u8],
}

fn plan_blocks<'a>(files: &'a [(&'a WebmFile, Vec<OutTrack>)]) -> Vec<PlannedBlock<'a>> {
    let mut blocks: Vec<PlannedBlock<'a>> = Vec::new();
    let mut base = 0usize;
    for (file, tracks) in files {
        for b in &file.blocks {
            let Some(pos) = tracks.iter().position(|t| t.src.number == b.track) else { continue };
            let ticks = b.time_ns.div_euclid(OUT_SCALE_NS as i64);
            blocks.push(PlannedBlock {
                out_track: base + pos,
                is_video: tracks[pos].src.kind == WebmTrackType::Video,
                ticks,
                keyframe: b.keyframe,
                payload: &b.payload,
            });
        }
        base += tracks.len();
    }
    blocks.sort_by(|a, b| a.ticks.cmp(&b.ticks).then(a.out_track.cmp(&b.out_track)));
    blocks
}

struct ClusterPlan {
    timestamp: i64,
    blocks: Vec<usize>,
}

fn cluster_blocks(blocks: &[PlannedBlock<'_>], has_video: bool) -> Vec<ClusterPlan> {
    let mut out: Vec<ClusterPlan> = Vec::new();
    let mut body_bytes: u64 = 0;
    for (i, b) in blocks.iter().enumerate() {
        let start_new = match out.last() {
            None => true,
            Some(c) => {
                let rel = b.ticks - c.timestamp;
                let video_key = has_video && b.keyframe && b.is_video;
                rel > 30_000 || rel.abs() > 32_000 || video_key || body_bytes > 5_000_000
            }
        };
        if start_new {
            out.push(ClusterPlan { timestamp: b.ticks, blocks: vec![i] });
            body_bytes = b.payload.len() as u64;
        } else {
            out.last_mut().unwrap().blocks.push(i);
            body_bytes += b.payload.len() as u64;
        }
    }
    out
}

/// Remux one or two WebM/MKV inputs into a single Matroska (or WebM) file.
/// doc_type should be "webm" for VP8/VP9/AV1+Opus/Vorbis, "matroska" otherwise.
pub fn mux_webm(
    inputs: &[&WebmFile],
    out_path: &Path,
    doc_type: &str,
) -> Result<MuxSummary, MuxError> {
    if inputs.is_empty() {
        return Err(MuxError::Invalid("no input files".into()));
    }
    let mut files: Vec<(&WebmFile, Vec<OutTrack>)> = Vec::new();
    let mut picked_video = false;
    let mut picked_audio = false;
    let mut next_num = 1u64;
    for f in inputs {
        let mut out_tracks = Vec::new();
        for t in &f.tracks {
            match t.kind {
                WebmTrackType::Video if !picked_video => {
                    picked_video = true;
                    out_tracks.push(OutTrack { src: t.clone(), out_number: next_num });
                    next_num += 1;
                }
                WebmTrackType::Audio if !picked_audio => {
                    picked_audio = true;
                    out_tracks.push(OutTrack { src: t.clone(), out_number: next_num });
                    next_num += 1;
                }
                _ => {}
            }
        }
        if !out_tracks.is_empty() {
            files.push((f, out_tracks));
        }
    }
    if files.is_empty() {
        return Err(MuxError::Invalid("no video or audio tracks found".into()));
    }
    let has_video = files
        .iter()
        .any(|(_, ts)| ts.iter().any(|t| t.src.kind == WebmTrackType::Video));
    let mut blocks = plan_blocks(&files);

    let first_tick = blocks.iter().map(|b| b.ticks).min().unwrap_or(0);
    for b in &mut blocks {
        b.ticks -= first_tick;
    }

    let last_tick = blocks.iter().map(|b| b.ticks).max().unwrap_or(0);
    let duration_ticks = (last_tick + 1) as f64;
    let info = elem(
        ID_INFO,
        &cat(&[
            elem_uint(0x2AD7B1, OUT_SCALE_NS),
            elem_float(0x4489, duration_ticks),
            elem_str(0x4D80, "MyDLM mux"),
            elem_str(0x5741, "MyDLM mux"),
        ]),
    );

    let all_tracks: Vec<&OutTrack> = files.iter().flat_map(|(_, ts)| ts.iter()).collect();
    let tracks = elem(
        ID_TRACKS,
        &cat(&all_tracks.iter().map(|t| track_entry(t)).collect::<Vec<_>>()),
    );

    let plans = cluster_blocks(&blocks, has_video);
    let mut cluster_blobs: Vec<Vec<u8>> = Vec::with_capacity(plans.len());
    let mut total_samples = 0usize;
    for plan in &plans {
        let mut body = elem_uint(0xE7, plan.timestamp as u64);
        for &bi in &plan.blocks {
            let b = &blocks[bi];
            let rel_signed = b.ticks - plan.timestamp;
            if rel_signed < i16::MIN as i64 || rel_signed > i16::MAX as i64 {
                return Err(MuxError::Invalid("block timestamp out of cluster range".into()));
            }
            let out_number = all_tracks[b.out_track].out_number;
            body.extend_from_slice(&block_elem(out_number, rel_signed as i16, b.keyframe, b.payload));
            total_samples += 1;
        }
        cluster_blobs.push(elem(ID_CLUSTER, &body));
    }

    let segment_payload_len: u64 = info.len() as u64
        + tracks.len() as u64
        + cluster_blobs.iter().map(|c| c.len() as u64).sum::<u64>();

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let file = std::fs::File::create(out_path)?;
    let mut w = BufWriter::with_capacity(1024 * 1024, file);
    let header = cat(&[ebml_header(doc_type), id_bytes(ID_SEGMENT), {
        let mut v = Vec::new();
        vint_size(segment_payload_len, &mut v);
        v
    }]);
    w.write_all(&header)?;
    w.write_all(&info)?;
    w.write_all(&tracks)?;
    for c in &cluster_blobs {
        w.write_all(c)?;
    }
    w.flush()?;
    let _ = (ID_SEEKHEAD, ID_CUES);

    let bytes_written = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    Ok(MuxSummary {
        bytes_written,
        tracks: all_tracks.len(),
        samples: total_samples,
    })
}
